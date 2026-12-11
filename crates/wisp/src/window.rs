//! The window: a toolbar document that hosts each tab's page as a sub-document.
//!
//! The toolbar is itself a page the engine renders, so the browser's own interface costs no
//! second UI toolkit. Painting is on the CPU into a shared-memory buffer: no GPU context, whose
//! driver alone costs tens of MiB and a steady stream of wakeups at rest.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::Instant;

use anyrender_vello_cpu::VelloCpuWindowRenderer;
use blitz_dom::node::Attribute;
use blitz_dom::{
    BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig, EventDriver, EventHandler,
    NodeId, NoopEventHandler, QualName, local_name, ns,
};
use blitz_html::HtmlDocument;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use blitz_shell::{BlitzApplication, BlitzShellProxy, WindowConfig, create_default_event_loop};
use blitz_traits::events::{DomEvent, DomEventData, EventState, UiEvent, UiEventData};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, Request};
use blitz_traits::time::Timestamp;
use keyboard_types::{Key, Modifiers, NamedKey};
use url::Url;
use winit::dpi::LogicalSize;
use winit::monitor::Fullscreen;
use winit::window::WindowAttributes;

use crate::page::Net;
use crate::script::{self, PageDoc, Parsed, Scripted};

pub fn run(start: Url, width: u32, height: u32, fullscreen: bool) -> Result<(), String> {
    let event_loop = create_default_event_loop();
    let (proxy, events) = BlitzShellProxy::new(event_loop.create_proxy());

    // A resource landing asks the window to redraw; the redraw's resolve picks it up.
    let net = Net::new(Arc::new(proxy.clone()));
    let browser = Browser::new(net, start);

    let attributes = WindowAttributes::default()
        .with_title("Wisp")
        .with_surface_size(LogicalSize::new(width, height))
        .with_fullscreen(fullscreen.then_some(Fullscreen::Borderless(None)));
    let mut app = BlitzApplication::new(proxy, events);
    app.add_window(WindowConfig::with_attributes(
        Box::new(browser),
        VelloCpuWindowRenderer::with_renderer(crate::headless::renderer(0, 0)),
        attributes,
    ));
    event_loop.run_app(Box::new(app)).map_err(|e| e.to_string())
}

/// Something the toolbar, the keyboard or the page asked for.
enum Action {
    /// Load what is typed in the URL bar.
    Go,
    Back,
    Forward,
    Reload,
    FocusUrl,
    NewTab,
    /// Close a tab; `None` is the one on screen.
    CloseTab(Option<u64>),
    SelectTab(u64),
    /// The tab this many places to the right, wrapping.
    StepTab(isize),
    Scroll(Scroll),
    /// Write what the window shows to the path in `WISP_SHOT` (for tests in a hidden compositor).
    Shot,
}

#[derive(Clone, Copy)]
enum Scroll {
    Lines(f64),
    Pages(f64),
    Top,
    Bottom,
}

/// How a load relates to a tab's history.
#[derive(Clone, Copy)]
enum Kind {
    /// A new entry after the current one.
    Push,
    /// The entry at this index, reached by back or forward.
    Jump(usize),
    /// The current entry again.
    Reload,
}

enum Msg {
    /// A link was followed or a form submitted inside a tab's page.
    Navigate { tab: u64, url: Url },
    Fetched { tab: u64, generation: u64, kind: Kind, asked: Url, result: Result<(String, Bytes), String> },
    /// The scripts a parsed page names have been fetched; it can run them and be shown.
    Scripts { tab: u64, generation: u64, sources: HashMap<Url, String> },
}

#[derive(Clone, Copy)]
struct Ids {
    tabs: NodeId,
    new_tab: NodeId,
    back: NodeId,
    forward: NodeId,
    reload: NodeId,
    url: NodeId,
    progress: NodeId,
    pages: NodeId,
}

/// Wakes the window's `poll` from another thread.
#[derive(Clone, Default)]
struct Wake(Arc<Mutex<Option<Waker>>>);

impl Wake {
    fn wake(&self) {
        // With no waker yet the window has never polled, and its first poll drains the queue.
        if let Some(waker) = self.0.lock().unwrap().as_ref() {
            waker.wake_by_ref();
        }
    }
}

/// A tab's page hands its link clicks to this.
struct Links {
    tab: u64,
    tx: Mutex<Sender<Msg>>,
    wake: Wake,
}

impl NavigationProvider for Links {
    fn navigate_to(&self, options: NavigationOptions) {
        let _ = self.tx.lock().unwrap().send(Msg::Navigate { tab: self.tab, url: options.url });
        self.wake.wake();
    }
}

struct Entry {
    url: Url,
    /// Where the page was scrolled to when it was left.
    scroll: f64,
}

/// A place to scroll a page to once it has been laid out far enough to have it.
enum Restore {
    Scroll(f64),
    Fragment(String),
}

struct Tab {
    id: u64,
    /// The element in `#pages` that holds the page.
    host: NodeId,
    /// Its entry in the tab strip, the text node of its title, and its close mark.
    button: NodeId,
    label: NodeId,
    close: NodeId,
    links: Arc<Links>,
    history: Vec<Entry>,
    at: usize,
    /// Counts loads, so an answer to a load that has been superseded is dropped.
    generation: u64,
    loading: bool,
    title: String,
    /// What the URL bar shows for this tab.
    address: String,
    restore: Option<(Restore, u8)>,
    /// A page that has been parsed and is waiting for its scripts before it is shown.
    waiting: Option<(Box<Scripted>, Kind, Url)>,
    /// Uncaught script errors in the page on screen.
    js_errors: usize,
}

struct Browser {
    chrome: BaseDocument,
    ids: Ids,
    net: Net,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Wake,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u64,
    frames: Option<FrameLog>,
}

/// With `WISP_FRAMES=<file>`, every frame is logged there: for measuring, not for use.
struct FrameLog {
    path: std::path::PathBuf,
    last_frame: Option<Instant>,
    last_write: Instant,
    lines: String,
}

impl FrameLog {
    fn from_env() -> Option<Self> {
        let path = std::env::var_os("WISP_FRAMES")?.into();
        Some(Self { path, last_frame: None, last_write: Instant::now(), lines: String::new() })
    }

    /// One line a frame: milliseconds since the last frame began, and spent on layout in this one.
    fn frame(&mut self, began: Instant) {
        use std::fmt::Write as _;
        let since = self.last_frame.map_or(0.0, |last| (began - last).as_secs_f64() * 1e3);
        let _ = writeln!(self.lines, "{since:.3} {:.3}", began.elapsed().as_secs_f64() * 1e3);
        self.last_frame = Some(began);
        if self.last_write.elapsed().as_secs() >= 1 {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = file.write_all(self.lines.as_bytes());
            }
            self.lines.clear();
            self.last_write = Instant::now();
        }
    }
}

const BLANK: &str = "about:blank";
/// How many layouts a pending scroll waits for its place to exist before giving up.
const RESTORE_TRIES: u8 = 40;

impl Browser {
    fn new(net: Net, start: Url) -> Self {
        let chrome: BaseDocument =
            HtmlDocument::from_markup(include_str!("chrome.html"), DocumentConfig::default()).into();
        let id = |name: &str| chrome.get_element_by_id(name).expect("chrome.html has this id");
        let ids = Ids {
            tabs: id("tabs"),
            new_tab: id("newtab"),
            back: id("back"),
            forward: id("forward"),
            reload: id("reload"),
            url: id("url"),
            progress: id("progress"),
            pages: id("pages"),
        };
        let (tx, rx) = mpsc::channel();
        let mut browser = Self {
            chrome,
            ids,
            net,
            tx,
            rx,
            wake: Wake::default(),
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            frames: FrameLog::from_env(),
        };
        browser.open_tab(start);
        browser
    }

    // ---- tabs

    /// Add a tab at the end, show it, and start loading `url` in it.
    fn open_tab(&mut self, url: Url) {
        let id = self.next_tab;
        self.next_tab += 1;

        let mut dom = self.chrome.mutate();
        let host = dom.create_element(html(local_name!("div")), vec![class("page")]);
        dom.append_children(self.ids.pages, &[host]);
        let button = dom.create_element(html(local_name!("div")), vec![class("tab")]);
        let title = dom.create_element(html(local_name!("span")), vec![class("title")]);
        let label = dom.create_text_node("New tab");
        let close = dom.create_element(html(local_name!("span")), vec![class("close")]);
        let cross = dom.create_text_node("\u{d7}");
        dom.append_children(title, &[label]);
        dom.append_children(close, &[cross]);
        dom.append_children(button, &[title, close]);
        dom.insert_nodes_before(self.ids.new_tab, &[button]);
        drop(dom);

        let links = Arc::new(Links { tab: id, tx: Mutex::new(self.tx.clone()), wake: self.wake.clone() });
        self.tabs.push(Tab {
            id,
            host,
            button,
            label,
            close,
            links,
            history: Vec::new(),
            at: 0,
            generation: 0,
            loading: false,
            title: String::new(),
            address: if url.as_str() == BLANK { String::new() } else { url.to_string() },
            restore: None,
            waiting: None,
            js_errors: 0,
        });
        self.select(self.tabs.len() - 1);
        self.load(self.tabs.len() - 1, url, Kind::Push);
    }

    fn close_tab(&mut self, index: usize) {
        let tab = self.tabs.remove(index);
        let mut dom = self.chrome.mutate();
        // Dropping the host drops the page: its document, styles and layout go with it.
        dom.remove_and_drop_node(tab.host);
        dom.remove_and_drop_node(tab.button);
        drop(dom);
        if self.tabs.is_empty() {
            self.open_tab(Url::parse(BLANK).unwrap());
            return;
        }
        let next = if index < self.active || self.active >= self.tabs.len() {
            self.active.saturating_sub(1)
        } else {
            self.active
        };
        self.select(next.min(self.tabs.len() - 1));
    }

    /// Put the tab at `index` on screen and make the toolbar describe it.
    fn select(&mut self, index: usize) {
        self.active = index;
        let marks: Vec<_> = self.tabs.iter().map(|tab| (tab.host, tab.button)).collect();
        let mut dom = self.chrome.mutate();
        for (i, (host, button)) in marks.into_iter().enumerate() {
            let on = i == index;
            dom.set_attribute(host, attr(local_name!("class")), if on { "page on" } else { "page" });
            dom.set_attribute(button, attr(local_name!("class")), if on { "tab on" } else { "tab" });
        }
        drop(dom);
        // An empty tab is waiting for an address; any other has a page that the keys belong to.
        if self.tabs[index].address.is_empty() {
            self.chrome.set_focus_to(self.ids.url);
        } else {
            self.chrome.clear_focus();
        }
        self.describe();
    }

    /// Make the toolbar and the window title describe the tab on screen.
    fn describe(&mut self) {
        let tab = &self.tabs[self.active];
        let (address, loading) = (tab.address.clone(), tab.loading);
        let (back, forward) = (tab.at > 0, tab.at + 1 < tab.history.len());
        let title = if tab.title.is_empty() { "Wisp".to_string() } else { format!("{} - Wisp", tab.title) };

        let mut dom = self.chrome.mutate();
        dom.set_attribute(self.ids.url, attr(local_name!("value")), &address);
        dom.set_attribute(self.ids.progress, attr(local_name!("class")), if loading { "on" } else { "" });
        for (node, enabled) in [(self.ids.back, back), (self.ids.forward, forward)] {
            if enabled {
                dom.clear_attribute(node, attr(local_name!("disabled")));
            } else {
                dom.set_attribute(node, attr(local_name!("disabled")), "");
            }
        }
        drop(dom);
        self.chrome.shell_provider.set_window_title(title);
        self.chrome.shell_provider.request_redraw();
    }

    /// The engine panicked while working on this tab's page. The page is gone (what state it
    /// was left in is unknown); the tab, its history and every other tab stay.
    fn crashed(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        tab.waiting = None;
        tab.restore = None;
        tab.loading = false;
        tab.title = "Page crashed".to_string();
        let (host, label) = (tab.host, tab.label);
        let address = tab.address.clone();
        let page = HtmlDocument::from_markup(
            &error_page_titled("This page crashed", &address, "Something in it broke the engine. Reload to try again."),
            DocumentConfig {
                shell_provider: Some(Arc::clone(&self.chrome.shell_provider)),
                ..Default::default()
            },
        );
        let mut dom = self.chrome.mutate();
        dom.set_sub_document(host, Box::new(page));
        dom.set_node_text(label, "Page crashed");
        drop(dom);
        if index == self.active {
            self.describe();
        }
    }

    /// Follow a page's title when a script changes it after the load.
    fn retitle(&mut self, index: usize, title: Option<String>) {
        let Some(title) = title.map(|title| title.trim().to_string()).filter(|title| !title.is_empty()) else {
            return;
        };
        if self.tabs[index].title == title {
            return;
        }
        let label = self.tabs[index].label;
        self.chrome.mutate().set_node_text(label, &title);
        self.tabs[index].title = title;
        if index == self.active {
            self.describe();
        }
    }

    fn index_of(&self, tab: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == tab)
    }

    // ---- loading

    /// Start fetching `url` for a tab. The page on screen stays until the answer arrives.
    fn load(&mut self, index: usize, url: Url, kind: Kind) {
        self.leave(index);
        let tab = &mut self.tabs[index];
        tab.generation += 1;
        tab.loading = true;
        tab.waiting = None;
        tab.address = if url.as_str() == BLANK { String::new() } else { url.to_string() };
        let (id, generation) = (tab.id, tab.generation);

        if url.as_str() == BLANK {
            self.show(index, kind, url, Ok((BLANK.to_string(), Bytes::new())));
            return;
        }
        if index == self.active {
            self.describe();
        }

        let provider = Arc::clone(&self.net.provider);
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        self.net.runtime.spawn(async move {
            let result = provider
                .fetch_async(Request::get(url.clone()))
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Fetched { tab: id, generation, kind, asked: url, result });
            wake.wake();
        });
    }

    /// Remember where the page on screen is scrolled to, before something replaces it.
    fn leave(&mut self, index: usize) {
        let scroll = self.page_scroll(index);
        let tab = &mut self.tabs[index];
        tab.restore = None;
        if let (Some(entry), Some(scroll)) = (tab.history.get_mut(tab.at), scroll) {
            entry.scroll = scroll;
        }
    }

    fn show(&mut self, index: usize, kind: Kind, asked: Url, result: Result<(String, Bytes), String>) {
        let (url, markup) = match result {
            Ok((final_url, body)) => {
                let mut url = Url::parse(&final_url).unwrap_or_else(|_| asked.clone());
                // Where to scroll to is the browser's business: a server never sees it, and a
                // redirect keeps it unless it names its own.
                if url.fragment().is_none() {
                    url.set_fragment(asked.fragment());
                }
                (url, crate::text::decode(&body).into_owned())
            }
            Err(error) => {
                let markup = error_page(asked.as_str(), &error);
                (asked, markup)
            }
        };

        // Parsing happens here, on the window's thread: tens of milliseconds for a large page.
        let parsed = script::parse(
            &markup,
            DocumentConfig {
                base_url: Some(url.to_string()),
                net_provider: Some(self.net.for_documents()),
                navigation_provider: Some(Arc::clone(&self.tabs[index].links) as _),
                shell_provider: Some(Arc::clone(&self.chrome.shell_provider)),
                ..Default::default()
            },
        );
        match parsed {
            Parsed::Ready(page) => self.present(index, kind, url, page),
            Parsed::Scripted(scripted) if scripted.wanted.is_empty() => {
                self.run_and_present(index, kind, url, scripted, HashMap::new());
            }
            Parsed::Scripted(scripted) => {
                // Scripts run in document order, so the page waits for all of the ones it names.
                let (id, generation) = (self.tabs[index].id, self.tabs[index].generation);
                let fetches: Vec<_> = scripted
                    .wanted
                    .iter()
                    .map(|url| self.net.runtime.spawn(script::fetch_source(Arc::clone(&self.net.provider), url.clone())))
                    .collect();
                self.tabs[index].waiting = Some((scripted, kind, url));
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                self.net.runtime.spawn(async move {
                    let mut sources = HashMap::new();
                    for fetch in fetches {
                        if let Ok(Some((url, text))) = fetch.await {
                            sources.insert(url, text);
                        }
                    }
                    let _ = tx.send(Msg::Scripts { tab: id, generation, sources });
                    wake.wake();
                });
            }
        }
    }

    fn run_and_present(&mut self, index: usize, kind: Kind, url: Url, scripted: Box<Scripted>, sources: HashMap<Url, String>) {
        let (page, ran) = scripted.run(sources, self.net.for_scripts());
        self.tabs[index].js_errors = ran.errors;
        self.present(index, kind, url, page);
    }

    /// Put a page that is ready on screen, and make the tab's history and toolbar say so.
    fn present(&mut self, index: usize, kind: Kind, url: Url, page: PageDoc) {
        let title = page.inner().find_title_node().map(|node| node.text_content());
        let (host, label) = (self.tabs[index].host, self.tabs[index].label);
        self.chrome.mutate().set_sub_document(host, page.boxed());

        let tab = &mut self.tabs[index];
        let blank = url.as_str() == BLANK;
        tab.restore = url.fragment().map(|f| (Restore::Fragment(f.to_string()), 0));
        match kind {
            Kind::Push => {
                tab.history.truncate(if tab.history.is_empty() { 0 } else { tab.at + 1 });
                tab.history.push(Entry { url: url.clone(), scroll: 0.0 });
                tab.at = tab.history.len() - 1;
            }
            Kind::Jump(at) => {
                tab.at = at;
                tab.history[at].url = url.clone();
                if tab.history[at].scroll > 0.0 {
                    tab.restore = Some((Restore::Scroll(tab.history[at].scroll), 0));
                }
            }
            Kind::Reload => {}
        }
        tab.loading = false;
        tab.address = if blank { String::new() } else { url.to_string() };
        tab.title = match title.as_deref().map(str::trim) {
            Some(title) if !title.is_empty() => title.to_string(),
            _ if blank => "New tab".to_string(),
            _ => url.host_str().unwrap_or(url.as_str()).to_string(),
        };
        let title = tab.title.clone();
        self.chrome.mutate().set_node_text(label, &title);

        if index == self.active {
            self.describe();
            if blank {
                self.chrome.set_focus_to(self.ids.url);
            }
        }
    }

    /// A link to another place in the page on screen scrolls there; nothing is fetched.
    fn scroll_within_page(&mut self, index: usize, url: &Url) -> bool {
        let tab = &self.tabs[index];
        let (Some(current), Some(fragment)) = (tab.history.get(tab.at), url.fragment()) else {
            return false;
        };
        let without_fragment = |url: &Url| {
            let mut url = url.clone();
            url.set_fragment(None);
            url
        };
        if without_fragment(&current.url) != without_fragment(url) {
            return false;
        }
        self.leave(index);
        let host = self.tabs[index].host;
        let Some(page) = self.chrome.get_node_mut(host).and_then(|host| host.subdoc_mut()) else {
            return false;
        };
        page.inner_mut().scroll_to_fragment(fragment);

        let tab = &mut self.tabs[index];
        tab.history.truncate(tab.at + 1);
        tab.history.push(Entry { url: url.clone(), scroll: 0.0 });
        tab.at += 1;
        tab.address = url.to_string();
        if index == self.active {
            self.describe();
        }
        true
    }

    // ---- scrolling

    fn page_scroll(&self, index: usize) -> Option<f64> {
        let host = self.chrome.get_node(self.tabs[index].host)?;
        Some(host.subdoc()?.inner().viewport_scroll().y)
    }

    /// Scroll the page on screen, as the keyboard asks.
    fn scroll(&mut self, by: Scroll) {
        let index = self.active;
        self.tabs[index].restore = None;
        let host = self.tabs[index].host;
        let Some(page) = self.chrome.get_node_mut(host).and_then(|host| host.subdoc_mut()) else {
            return;
        };
        let mut page = page.inner_mut();
        let view = page.viewport().window_size.1 as f64 / page.viewport().scale_f64();
        let down = match by {
            Scroll::Lines(lines) => lines * 40.0,
            Scroll::Pages(pages) => pages * (view - 40.0).max(40.0),
            Scroll::Top => -1e9,
            Scroll::Bottom => 1e9,
        };
        // The viewport scrolls the way a wheel does: a negative amount moves down the page.
        let moved = page.scroll_viewport_by_has_changed(0.0, -down);
        drop(page);
        if moved {
            self.chrome.shell_provider.request_redraw();
        }
    }

    /// After a layout: scroll pages that were waiting for a place to exist.
    fn apply_restores(&mut self) {
        for index in 0..self.tabs.len() {
            let Some((restore, tries)) = self.tabs[index].restore.take() else { continue };
            let host = self.tabs[index].host;
            let Some(page) = self.chrome.get_node_mut(host).and_then(|host| host.subdoc_mut()) else {
                continue;
            };
            let mut page = page.inner_mut();
            let arrived = match &restore {
                Restore::Fragment(fragment) => page.scroll_to_fragment(fragment),
                Restore::Scroll(target) => {
                    let now = page.viewport_scroll().y;
                    page.scroll_viewport_by(0.0, now - target);
                    (page.viewport_scroll().y - target).abs() < 1.0
                }
            };
            drop(page);
            // A page still fetching its styles is shorter than it will be: try again next layout.
            if !arrived && tries < RESTORE_TRIES {
                self.tabs[index].restore = Some((restore, tries + 1));
            }
        }
    }

    /// Whether a key press belongs to the page or the URL bar as typing, not to the browser.
    fn typing(&self) -> bool {
        if self.chrome.get_focussed_node_id() == Some(self.ids.url) {
            return true;
        }
        let Some(host) = self.chrome.get_node(self.tabs[self.active].host) else { return false };
        let Some(page) = host.subdoc() else { return false };
        let page = page.inner();
        page.get_focussed_node_id()
            .and_then(|id| page.get_node(id))
            .and_then(|node| node.element_data())
            .is_some_and(|el| el.text_input_data().is_some())
    }

    // ---- actions

    fn act(&mut self, action: Action) {
        let index = self.active;
        match action {
            Action::Go => {
                if let Some(url) = crate::address::from_typed(&self.url_text()) {
                    self.load(index, url, Kind::Push);
                }
            }
            Action::Back if self.tabs[index].at > 0 => {
                let at = self.tabs[index].at - 1;
                let url = self.tabs[index].history[at].url.clone();
                self.load(index, url, Kind::Jump(at));
            }
            Action::Forward if self.tabs[index].at + 1 < self.tabs[index].history.len() => {
                let at = self.tabs[index].at + 1;
                let url = self.tabs[index].history[at].url.clone();
                self.load(index, url, Kind::Jump(at));
            }
            Action::Back | Action::Forward => {}
            Action::Reload => {
                let tab = &self.tabs[index];
                if let Some(entry) = tab.history.get(tab.at) {
                    self.load(index, entry.url.clone(), Kind::Reload);
                }
            }
            Action::FocusUrl => {
                self.chrome.set_focus_to(self.ids.url);
            }
            Action::NewTab => self.open_tab(Url::parse(BLANK).unwrap()),
            Action::CloseTab(tab) => {
                let index = tab.map_or(Some(index), |id| self.index_of(id));
                if let Some(index) = index {
                    self.close_tab(index);
                }
            }
            Action::SelectTab(tab) => {
                if let Some(index) = self.index_of(tab) {
                    self.select(index);
                }
            }
            Action::StepTab(by) => {
                let count = self.tabs.len() as isize;
                self.select((index as isize + by).rem_euclid(count) as usize);
            }
            Action::Scroll(by) => self.scroll(by),
            Action::Shot => {
                if let Ok(path) = std::env::var("WISP_SHOT") {
                    let (width, height) = self.chrome.viewport().window_size;
                    let scale = self.chrome.viewport().scale_f64();
                    let result = crate::headless::shot(&mut self.chrome, &path, width, height, scale);
                    if let Err(error) = result {
                        eprintln!("wisp: {error}");
                    }
                }
            }
        }
    }

    fn url_text(&self) -> String {
        self.chrome
            .get_node(self.ids.url)
            .and_then(|node| node.element_data())
            .and_then(|el| el.text_input_data())
            .map(|input| input.editor.raw_text().to_string())
            .unwrap_or_default()
    }

    /// Take what other threads and the pages have sent since the last time.
    fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                Msg::Navigate { tab, url } => {
                    if let Some(index) = self.index_of(tab)
                        && !self.scroll_within_page(index, &url)
                    {
                        self.load(index, url, Kind::Push);
                    }
                }
                Msg::Fetched { tab, generation, kind, asked, result } => {
                    // The tab may have been closed, or have asked for something else since.
                    if let Some(index) = self.index_of(tab)
                        && self.tabs[index].generation == generation
                    {
                        self.show(index, kind, asked, result);
                    }
                }
                Msg::Scripts { tab, generation, sources } => {
                    if let Some(index) = self.index_of(tab)
                        && self.tabs[index].generation == generation
                        && let Some((scripted, kind, url)) = self.tabs[index].waiting.take()
                    {
                        self.run_and_present(index, kind, url, scripted, sources);
                    }
                }
            }
        }
        changed
    }
}

impl Document for Browser {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.chrome)
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.chrome)
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        let mut actions = Vec::new();
        let shortcut = match &event.data {
            UiEventData::KeyDown(key) => shortcut(&key.key, key.modifiers, self.typing()),
            _ => None,
        };
        if let Some(action) = shortcut {
            actions.push(action);
        } else {
            if matches!(event.data, UiEventData::Wheel(_)) {
                // A person scrolling outranks a scroll the page was waiting to be given.
                self.tabs[self.active].restore = None;
            }
            let tabs = self.tabs.iter().map(|tab| (tab.id, tab.button, tab.close)).collect();
            let handler = ChromeEvents { ids: self.ids, tabs, actions: &mut actions, url_enter: false };
            let mut driver = EventDriver::new(&mut self.chrome, handler);
            // The event goes on into the page, and its scripts, from here.
            if catch_unwind(AssertUnwindSafe(|| driver.handle_ui_event(event))).is_err() {
                self.crashed(self.active);
            }
            // A listener in the page may have renamed it.
            let host = self.tabs[self.active].host;
            let title = self
                .chrome
                .get_node(host)
                .and_then(|host| host.subdoc())
                .and_then(|page| page.inner().find_title_node().map(|node| node.text_content()));
            self.retitle(self.active, title);
        }
        for action in actions {
            self.act(action);
        }
    }

    fn poll(&mut self, task_context: Option<Context<'_>>) -> bool {
        if let Some(cx) = task_context {
            let mut slot = self.wake.0.lock().unwrap();
            if slot.is_none() {
                *slot = Some(cx.waker().clone());
            }
        }

        let mut changed = self.drain();
        // Only the page on screen runs its timers. One out of sight is frozen until it is shown
        // again: the cheapest thing a hidden tab can do is nothing.
        let host = self.tabs[self.active].host;
        if let Some(page) = self.chrome.get_node_mut(host).and_then(|host| host.subdoc_mut()) {
            let waker = self.wake.0.lock().unwrap().clone();
            let polled = catch_unwind(AssertUnwindSafe(|| {
                // A script may have renamed the page.
                page.poll(waker.as_ref().map(Context::from_waker))
                    .then(|| page.inner().find_title_node().map(|node| node.text_content()))
            }));
            match polled {
                Ok(Some(title)) => {
                    changed = true;
                    self.retitle(self.active, title);
                }
                Ok(None) => {}
                Err(_) => {
                    changed = true;
                    self.crashed(self.active);
                }
            }
        }
        if self.chrome.has_pending_events() {
            EventDriver::new(&mut self.chrome, NoopEventHandler).flush_pending_events();
            changed = true;
        }
        changed
    }

    fn resolve_and_settle(&mut self, now: Timestamp, waker: Option<&Waker>) {
        let began = Instant::now();
        // As the default does: lay out, let queued events run, lay out what they changed.
        // Laying out the toolbar lays out the page inside it.
        if catch_unwind(AssertUnwindSafe(|| self.chrome.resolve_frame(now))).is_err() {
            self.crashed(self.active);
            self.chrome.resolve_frame(now);
        }
        let mut passes = 0;
        while self.chrome.has_pending_events() {
            if passes == 3 {
                if let Some(waker) = waker {
                    waker.wake_by_ref();
                }
                break;
            }
            self.poll(waker.map(Context::from_waker));
            self.chrome.resolve_at_frame_time();
            passes += 1;
        }
        // Scrolling moves nothing in the layout, so it is in time for this frame's paint.
        self.apply_restores();
        if let Some(frames) = &mut self.frames {
            frames.frame(began);
        }
    }
}

/// Watches events in the toolbar document for the few the browser itself acts on.
struct ChromeEvents<'a> {
    ids: Ids,
    /// Each tab's id, its entry in the strip and its close mark.
    tabs: Vec<(u64, NodeId, NodeId)>,
    actions: &'a mut Vec<Action>,
    url_enter: bool,
}

impl EventHandler for ChromeEvents<'_> {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut DomEvent,
        _doc: &mut dyn Document,
        _state: &mut EventState,
    ) {
        match &event.data {
            DomEventData::Click(_) => {
                let ids = self.ids;
                if chain.contains(&ids.back) {
                    self.actions.push(Action::Back);
                } else if chain.contains(&ids.forward) {
                    self.actions.push(Action::Forward);
                } else if chain.contains(&ids.reload) {
                    self.actions.push(Action::Reload);
                } else if chain.contains(&ids.new_tab) {
                    self.actions.push(Action::NewTab);
                } else if chain.contains(&ids.tabs) {
                    for &(tab, button, close) in &self.tabs {
                        if chain.contains(&close) {
                            self.actions.push(Action::CloseTab(Some(tab)));
                        } else if chain.contains(&button) {
                            self.actions.push(Action::SelectTab(tab));
                        }
                    }
                }
            }
            DomEventData::KeyDown(key)
                if key.key == Key::Named(NamedKey::Enter)
                    && chain.contains(&self.ids.url)
                    && !self.url_enter =>
            {
                self.url_enter = true;
                self.actions.push(Action::Go);
            }
            _ => {}
        }
    }
}

/// The browser's own keys. `typing` is whether text is being entered somewhere, in which case
/// keys that are also characters or caret movement are left alone.
fn shortcut(key: &Key, modifiers: Modifiers, typing: bool) -> Option<Action> {
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    let alt = modifiers.contains(Modifiers::ALT);
    let shift = modifiers.contains(Modifiers::SHIFT);
    let letter = |c: &str| match key {
        Key::Character(typed) => typed.eq_ignore_ascii_case(c),
        _ => false,
    };
    if ctrl {
        return match key {
            _ if letter("l") => Some(Action::FocusUrl),
            _ if letter("r") => Some(Action::Reload),
            _ if letter("t") => Some(Action::NewTab),
            _ if letter("w") => Some(Action::CloseTab(None)),
            Key::Named(NamedKey::Tab) => Some(Action::StepTab(if shift { -1 } else { 1 })),
            Key::Named(NamedKey::PageDown) => Some(Action::StepTab(1)),
            Key::Named(NamedKey::PageUp) => Some(Action::StepTab(-1)),
            _ => None,
        };
    }
    match key {
        Key::Named(NamedKey::F5) => Some(Action::Reload),
        Key::Named(NamedKey::F12) if std::env::var_os("WISP_SHOT").is_some() => Some(Action::Shot),
        Key::Named(NamedKey::ArrowLeft) if alt => Some(Action::Back),
        Key::Named(NamedKey::ArrowRight) if alt => Some(Action::Forward),
        Key::Named(NamedKey::PageDown) => Some(Action::Scroll(Scroll::Pages(1.0))),
        Key::Named(NamedKey::PageUp) => Some(Action::Scroll(Scroll::Pages(-1.0))),
        _ if typing || alt => None,
        Key::Named(NamedKey::ArrowDown) => Some(Action::Scroll(Scroll::Lines(1.0))),
        Key::Named(NamedKey::ArrowUp) => Some(Action::Scroll(Scroll::Lines(-1.0))),
        Key::Named(NamedKey::Home) => Some(Action::Scroll(Scroll::Top)),
        Key::Named(NamedKey::End) => Some(Action::Scroll(Scroll::Bottom)),
        Key::Character(c) if c == " " => {
            Some(Action::Scroll(Scroll::Pages(if shift { -1.0 } else { 1.0 })))
        }
        _ => None,
    }
}

fn attr(local: blitz_dom::LocalName) -> QualName {
    QualName::new(None, ns!(), local)
}

fn html(local: blitz_dom::LocalName) -> QualName {
    QualName::new(None, ns!(html), local)
}

fn class(value: &str) -> Attribute {
    Attribute { name: attr(local_name!("class")), value: value.to_string() }
}

fn error_page(url: &str, error: &str) -> String {
    error_page_titled("This page could not be loaded", url, error)
}

fn error_page_titled(heading: &str, url: &str, detail: &str) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        "<!doctype html><title>{heading}</title>\
         <body style=\"font: 15px/1.5 system-ui, sans-serif; margin: 4em auto; max-width: 36em; color: #27272a\">\
         <h1 id=\"what\" style=\"font-size: 1.4em\">{heading}</h1>\
         <p style=\"word-break: break-all\">{}</p><p style=\"color: #71717a\">{}</p></body>",
        escape(url),
        escape(detail)
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use blitz_traits::events::{
        BlitzKeyEvent, BlitzPointerEvent, BlitzPointerId, BlitzWheelDelta, BlitzWheelEvent, BlitzWheelPhase,
        BlitzWheelSource, MouseEventButton, MouseEventButtons, PointerCoords,
    };
    use blitz_traits::net::NetWaker;
    use blitz_traits::events::KeyState;
    use keyboard_types::{Code, Location};
    use blitz_traits::shell::{ColorScheme, Viewport};
    use blitz_traits::time::Timestamp;

    use super::*;

    struct NoWake;
    impl NetWaker for NoWake {
        fn wake(&self, _doc: usize) {}
    }

    /// A browser with no window, showing `html`, laid out at 1000x700.
    fn browser(html: &str) -> (Browser, std::path::PathBuf) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wisp-test-{}-{n}.html", std::process::id()));
        std::fs::write(&path, html).unwrap();
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), Url::from_file_path(&path).unwrap());
        browser.chrome.set_viewport(Viewport::new(1000, 700, 1.0, ColorScheme::Light));
        settle(&mut browser);
        (browser, path)
    }

    /// Run the browser's queue until the page it is loading is on screen, then lay out.
    fn settle(browser: &mut Browser) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while browser.tabs.iter().any(|tab| tab.loading) {
            assert!(Instant::now() < deadline, "the page never arrived");
            std::thread::sleep(Duration::from_millis(2));
            browser.poll(None);
        }
        frame(browser);
    }

    /// What the window does for a frame: lay out, then scroll pages that were waiting to be.
    fn frame(browser: &mut Browser) {
        browser.resolve_and_settle(Timestamp::ZERO, None);
    }

    fn key(browser: &mut Browser, key: Key, modifiers: Modifiers) {
        let event = BlitzKeyEvent {
            key,
            code: Code::Unidentified,
            modifiers,
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        };
        send(browser, UiEventData::KeyDown(event));
    }

    fn active(browser: &Browser) -> &Tab {
        &browser.tabs[browser.active]
    }

    fn coords(x: f32, y: f32) -> PointerCoords {
        PointerCoords { page_x: x, page_y: y, screen_x: x, screen_y: y, client_x: x, client_y: y }
    }

    fn pointer(x: f32, y: f32, pressed: bool) -> BlitzPointerEvent {
        BlitzPointerEvent {
            id: BlitzPointerId::mouse(),
            is_primary: true,
            coords: coords(x, y),
            button: MouseEventButton::Main,
            buttons: if pressed { MouseEventButtons::Primary } else { MouseEventButtons::None },
            mods: Modifiers::empty(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        }
    }

    fn send(browser: &mut Browser, data: UiEventData) {
        browser.handle_ui_event(UiEvent::new(data, Timestamp::ZERO));
        browser.poll(None);
        frame(browser);
    }

    fn page_scroll(browser: &Browser) -> f64 {
        browser.page_scroll(browser.active).expect("a page is shown")
    }

    #[test]
    fn a_page_can_fetch_its_resources_during_layout() {
        // The stylesheet is asked for when the page is resolved, on this thread, which has not
        // entered the network runtime. This used to panic.
        let css = std::env::temp_dir().join(format!("wisp-test-{}.css", std::process::id()));
        std::fs::write(&css, "body { margin: 0 }").unwrap();
        let html = format!(
            "<!doctype html><link rel=stylesheet href='{}'><body><p>styled</p>",
            Url::from_file_path(&css).unwrap()
        );
        let (mut browser, path) = browser(&html);
        frame(&mut browser);
        assert!(browser.page_scroll(0).is_some());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(css);
    }

    #[test]
    fn a_link_into_the_same_page_scrolls_without_loading() {
        let (mut browser, path) = browser(
            "<!doctype html><body><div style='height:3000px'>top</div><h2 id='end'>End</h2>\
             <div style='height:3000px'></div>",
        );
        let loads = active(&browser).generation;
        let mut target = Url::from_file_path(&path).unwrap();
        target.set_fragment(Some("end"));
        active(&browser).links.navigate_to(NavigationOptions::new(target.clone(), None, 0));
        browser.poll(None);
        frame(&mut browser);

        assert_eq!(active(&browser).generation, loads, "nothing was fetched");
        assert!(page_scroll(&browser) >= 3000.0, "scrolled to the heading");
        assert_eq!(browser.url_text(), target.as_str());
        assert_eq!(active(&browser).history.len(), 2);
        let _ = std::fs::remove_file(path);
    }

    const TALL: &str = "<!doctype html><title>Tall</title><body><div style='height:5000px'>top</div>";

    #[test]
    fn the_wheel_scrolls_the_page() {
        let (mut browser, path) = browser(TALL);
        assert_eq!(page_scroll(&browser), 0.0);
        send(&mut browser, UiEventData::PointerMove(pointer(500.0, 400.0, false)));
        send(
            &mut browser,
            UiEventData::Wheel(BlitzWheelEvent {
                delta: BlitzWheelDelta::Pixels(0.0, -300.0),
                phase: BlitzWheelPhase::Moved,
                source: BlitzWheelSource::Wheel,
                coords: coords(500.0, 400.0),
                buttons: MouseEventButtons::None,
                mods: Modifiers::empty(),
                element: Default::default(),
            }),
        );
        assert_eq!(page_scroll(&browser), 300.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn keys_scroll_the_page_but_not_while_typing() {
        let (mut browser, path) = browser(TALL);
        let host = browser.chrome.get_node(active(&browser).host).unwrap();
        let view = host.final_layout().size.height as f64;
        assert!(view > 500.0 && view < 700.0, "the page gets the window less the toolbar: {view}");
        key(&mut browser, Key::Named(NamedKey::PageDown), Modifiers::empty());
        assert_eq!(page_scroll(&browser), view - 40.0, "a page less a line of overlap");
        key(&mut browser, Key::Named(NamedKey::ArrowDown), Modifiers::empty());
        assert_eq!(page_scroll(&browser), view);
        key(&mut browser, Key::Character(" ".into()), Modifiers::SHIFT);
        assert_eq!(page_scroll(&browser), 40.0);
        key(&mut browser, Key::Named(NamedKey::End), Modifiers::empty());
        let bottom = page_scroll(&browser);
        assert!(bottom > 4000.0);
        key(&mut browser, Key::Named(NamedKey::Home), Modifiers::empty());
        assert_eq!(page_scroll(&browser), 0.0);

        // In the URL bar a space is a space and Home moves the caret.
        key(&mut browser, Key::Character("l".into()), Modifiers::CONTROL);
        key(&mut browser, Key::Character(" ".into()), Modifiers::empty());
        key(&mut browser, Key::Named(NamedKey::End), Modifiers::empty());
        assert_eq!(page_scroll(&browser), 0.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn back_returns_to_where_the_page_was_left() {
        let (mut browser, path) = browser(TALL);
        key(&mut browser, Key::Named(NamedKey::PageDown), Modifiers::empty());
        key(&mut browser, Key::Named(NamedKey::PageDown), Modifiers::empty());
        let left_at = page_scroll(&browser);
        assert!(left_at > 1000.0);

        let (_, other) = self::browser("<!doctype html><title>Other</title><body>other");
        active(&browser).links.navigate_to(NavigationOptions::new(Url::from_file_path(&other).unwrap(), None, 0));
        browser.poll(None);
        settle(&mut browser);
        assert_eq!(active(&browser).title, "Other");
        assert_eq!(page_scroll(&browser), 0.0);

        key(&mut browser, Key::Named(NamedKey::ArrowLeft), Modifiers::ALT);
        settle(&mut browser);
        assert_eq!(active(&browser).title, "Tall");
        assert_eq!(page_scroll(&browser), left_at);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(other);
    }

    #[test]
    fn a_fragment_in_the_address_is_scrolled_to_on_load() {
        let (browser, path) = browser(
            "<!doctype html><body><div style='height:3000px'>top</div><h2 id='end'>End</h2>\
             <div style='height:3000px'></div>",
        );
        drop(browser);
        let mut target = Url::from_file_path(&path).unwrap();
        target.set_fragment(Some("end"));
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), target);
        browser.chrome.set_viewport(Viewport::new(1000, 700, 1.0, ColorScheme::Light));
        settle(&mut browser);
        frame(&mut browser);
        assert!(page_scroll(&browser) >= 3000.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn tabs_open_switch_and_close() {
        let (mut browser, path) = browser(TALL);
        key(&mut browser, Key::Named(NamedKey::PageDown), Modifiers::empty());
        let scrolled = page_scroll(&browser);

        key(&mut browser, Key::Character("t".into()), Modifiers::CONTROL);
        assert_eq!((browser.tabs.len(), browser.active), (2, 1));
        assert_eq!(active(&browser).title, "New tab");
        assert_eq!(browser.url_text(), "");
        assert_eq!(browser.chrome.get_focussed_node_id(), Some(browser.ids.url), "ready to type an address");

        // The first tab kept its page and its place while it was out of sight.
        key(&mut browser, Key::Named(NamedKey::Tab), Modifiers::CONTROL);
        assert_eq!(browser.active, 0);
        assert_eq!(active(&browser).title, "Tall");
        assert_eq!(page_scroll(&browser), scrolled);
        assert_eq!(browser.url_text(), Url::from_file_path(&path).unwrap().as_str());
        assert_ne!(browser.chrome.get_focussed_node_id(), Some(browser.ids.url), "keys go to the page again");

        // Clicking a tab in the strip selects it; clicking its cross closes it.
        let centre = |browser: &Browser, node: NodeId| {
            let node = browser.chrome.get_node(node).unwrap();
            let at = node.absolute_position(0.0, 0.0);
            (at.x + node.final_layout().size.width / 2.0, at.y + node.final_layout().size.height / 2.0)
        };
        let click = |browser: &mut Browser, (x, y): (f32, f32)| {
            send(browser, UiEventData::PointerMove(pointer(x, y, false)));
            send(browser, UiEventData::PointerDown(pointer(x, y, true)));
            send(browser, UiEventData::PointerUp(pointer(x, y, false)));
        };
        let second = centre(&browser, browser.tabs[1].button);
        click(&mut browser, second);
        assert_eq!(browser.active, 1);
        let cross = centre(&browser, browser.tabs[1].close);
        click(&mut browser, cross);
        assert_eq!((browser.tabs.len(), browser.active), (1, 0));
        assert_eq!(active(&browser).title, "Tall");

        // Closing the last tab leaves an empty one, not an empty window.
        key(&mut browser, Key::Character("w".into()), Modifiers::CONTROL);
        assert_eq!(browser.tabs.len(), 1);
        assert_eq!(active(&browser).title, "New tab");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_legacy_page_is_read_in_its_own_encoding() {
        let path = std::env::temp_dir().join(format!("wisp-test-{}-latin1.html", std::process::id()));
        std::fs::write(&path, b"<!doctype html><meta charset=iso-8859-1><title>Caf\xe9</title><body>x").unwrap();
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), Url::from_file_path(&path).unwrap());
        settle(&mut browser);
        assert_eq!(active(&browser).title, "Caf\u{e9}");
        let _ = std::fs::remove_file(path);
    }

    /// The text of the element with this id in the page on screen.
    fn text_of(browser: &Browser, id: &str) -> String {
        let host = browser.chrome.get_node(active(browser).host).unwrap();
        let page = host.subdoc().expect("a page is shown").inner();
        let node = page.get_element_by_id(id).unwrap_or_else(|| panic!("no #{id}"));
        page.get_node(node).unwrap().text_content()
    }

    /// Where the middle of the element with this id is, in window coordinates.
    fn middle_of(browser: &Browser, id: &str) -> (f32, f32) {
        let host = browser.chrome.get_node(active(browser).host).unwrap();
        let origin = host.absolute_position(0.0, 0.0);
        let page = host.subdoc().unwrap().inner();
        let node = page.get_node(page.get_element_by_id(id).unwrap()).unwrap();
        let at = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        (origin.x + at.x + size.width / 2.0, origin.y + at.y + size.height / 2.0)
    }

    fn click(browser: &mut Browser, (x, y): (f32, f32)) {
        send(browser, UiEventData::PointerMove(pointer(x, y, false)));
        send(browser, UiEventData::PointerDown(pointer(x, y, true)));
        send(browser, UiEventData::PointerUp(pointer(x, y, false)));
    }

    #[test]
    fn a_script_builds_the_page_and_names_it() {
        let (browser, path) = browser(
            "<!doctype html><title>Before</title><body><p id='out'>static</p><ul id='list'></ul>\
             <script>\
               document.getElementById('out').textContent = 'sum ' + [1, 2, 3].reduce((a, b) => a + b);\
               for (const name of ['a', 'b', 'c']) {\
                 const item = document.createElement('li');\
                 item.textContent = name;\
                 document.getElementById('list').appendChild(item);\
               }\
               document.title = 'After';\
             </script>",
        );
        assert_eq!(text_of(&browser, "out"), "sum 6");
        assert_eq!(text_of(&browser, "list"), "abc");
        assert_eq!(active(&browser).title, "After");
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_script_in_its_own_file_runs_before_the_one_after_it() {
        let js = std::env::temp_dir().join(format!("wisp-test-{}-order.js", std::process::id()));
        std::fs::write(&js, "window.fromFile = 'file first';").unwrap();
        let html = format!(
            "<!doctype html><body><p id='out'></p><script src='{}'></script>\
             <script>document.getElementById('out').textContent = window.fromFile + ', then inline';</script>",
            Url::from_file_path(&js).unwrap()
        );
        let (browser, path) = browser(&html);
        assert_eq!(text_of(&browser, "out"), "file first, then inline");
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(js);
    }

    #[test]
    fn a_click_reaches_the_pages_listener() {
        let (mut browser, path) = browser(
            "<!doctype html><body><button id='more' style='width:120px;height:40px'>More</button>\
             <p id='count'>0</p>\
             <script>\
               let clicks = 0;\
               document.getElementById('more').addEventListener('click', () => {\
                 document.getElementById('count').textContent = String(++clicks);\
               });\
             </script>",
        );
        let button = middle_of(&browser, "more");
        click(&mut browser, button);
        click(&mut browser, button);
        assert_eq!(text_of(&browser, "count"), "2");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_timer_runs_while_the_page_is_on_screen_and_not_while_it_is_hidden() {
        let (mut browser, path) = browser(
            "<!doctype html><body><p id='out'>waiting</p>\
             <script>setTimeout(() => { document.getElementById('out').textContent = 'done'; }, 30);</script>",
        );
        assert_eq!(text_of(&browser, "out"), "waiting");

        // Behind another tab, the timer comes due and nothing runs it.
        key(&mut browser, Key::Character("t".into()), Modifiers::CONTROL);
        std::thread::sleep(Duration::from_millis(60));
        browser.poll(None);
        key(&mut browser, Key::Named(NamedKey::Tab), Modifiers::CONTROL);
        browser.poll(None);
        frame(&mut browser);
        assert_eq!(text_of(&browser, "out"), "done", "it runs once the page is back");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_page_without_scripts_never_gets_an_engine() {
        for markup in [
            "<!doctype html><p>plain</p>",
            "<!doctype html><script type='application/ld+json'>{\"a\": 1}</script><p>data only</p>",
        ] {
            assert!(matches!(script::parse(markup, DocumentConfig::default()), Parsed::Ready(PageDoc::Static(_))));
        }
        for markup in [
            "<!doctype html><script>1</script>",
            "<!doctype html><script type='module'>1</script>",
            "<!doctype html><button onclick='1'>x</button>",
        ] {
            assert!(matches!(script::parse(markup, DocumentConfig::default()), Parsed::Scripted(_)));
        }
    }

    #[test]
    fn an_error_in_a_script_is_counted_and_the_page_still_shows() {
        let (browser, path) = browser(
            "<!doctype html><body><p id='out'>shown</p><script>nothing.here();</script>\
             <script>document.getElementById('out').textContent += ' and the next script ran';</script>",
        );
        assert_eq!(text_of(&browser, "out"), "shown and the next script ran");
        assert_eq!(active(&browser).js_errors, 1);
        let _ = std::fs::remove_file(path);
    }

    /// The corpus's script-built page, from a folder of its own with a small data file.
    fn app() -> (Browser, std::path::PathBuf) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wisp-test-{}-app-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pages = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/pages");
        for name in ["app.html", "app.js"] {
            std::fs::copy(pages.join(name), dir.join(name)).unwrap();
        }
        std::fs::write(
            dir.join("app.json"),
            r#"[{"id":1,"name":"Quiet Valve","kind":"valve","stock":4,"price":900},
                {"id":2,"name":"Fast Gear","kind":"gear","stock":10,"price":250},
                {"id":3,"name":"Lean Gear","kind":"gear","stock":1,"price":100}]"#,
        )
        .unwrap();
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), Url::from_file_path(dir.join("app.html")).unwrap());
        browser.chrome.set_viewport(Viewport::new(1000, 700, 1.0, ColorScheme::Light));
        settle(&mut browser);
        (browser, dir)
    }

    /// Where the middle of the first element matching a selector is, in window coordinates.
    fn middle_of_first(browser: &Browser, selector: &str) -> (f32, f32) {
        let host = browser.chrome.get_node(active(browser).host).unwrap();
        let origin = host.absolute_position(0.0, 0.0);
        let page = host.subdoc().unwrap().inner();
        let node = page.query_selector(selector).unwrap().unwrap_or_else(|| panic!("no {selector}"));
        let node = page.get_node(node).unwrap();
        let at = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        (origin.x + at.x + size.width / 2.0, origin.y + at.y + size.height / 2.0)
    }

    #[test]
    fn the_script_built_app_loads_sorts_and_switches_views() {
        let (mut browser, dir) = app();
        assert_eq!(active(&browser).js_errors, 0);
        assert_eq!(active(&browser).title, "Parts: list (3)");
        assert_eq!(text_of(&browser, "status"), "3 of 3 parts");
        assert!(text_of(&browser, "rows").starts_with("Fast Gear"), "sorted by name");

        // A click on a column header sorts by it; a second one reverses.
        let price = middle_of_first(&browser, "th[data-sort=price]");
        click(&mut browser, price);
        assert!(text_of(&browser, "rows").starts_with("Lean Gear"), "cheapest first: {}", text_of(&browser, "rows"));
        let price = middle_of_first(&browser, "th[data-sort=price]");
        click(&mut browser, price);
        assert!(text_of(&browser, "rows").starts_with("Quiet Valve"));

        // A click in the page's own navigation changes the #fragment, and the view with it.
        let totals = middle_of_first(&browser, "a[data-view=totals]");
        click(&mut browser, totals);
        browser.poll(None);
        frame(&mut browser);
        assert_eq!(active(&browser).title, "Parts: totals (3)");
        assert!(text_of(&browser, "totals").contains("gear11"), "11 gears in stock: {}", text_of(&browser, "totals"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_apps_timer_ticks_and_stops() {
        let (mut browser, dir) = app();
        let about = middle_of_first(&browser, "a[data-view=about]");
        click(&mut browser, about);
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(10));
            browser.poll(None);
        }
        frame(&mut browser);
        assert_eq!(text_of(&browser, "ticks"), "5", "five ticks, then the page clears its interval");
        assert_eq!(text_of(&browser, "engine"), "function function function function");
        assert_eq!(text_of(&browser, "loaded"), "3");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn typing_in_the_apps_filter_narrows_the_list() {
        let (mut browser, dir) = app();
        let filter = middle_of_first(&browser, "#filter");
        click(&mut browser, filter);
        for letter in ["g", "e", "a", "r"] {
            let event = BlitzKeyEvent {
                key: Key::Character(letter.into()),
                code: Code::Unidentified,
                modifiers: Modifiers::empty(),
                location: Location::Standard,
                is_auto_repeating: false,
                is_composing: false,
                state: KeyState::Pressed,
                text: Some(letter.into()),
            };
            send(&mut browser, UiEventData::KeyDown(event));
        }
        assert_eq!(text_of(&browser, "status"), "2 of 3 parts");
        assert_eq!(active(&browser).title, "Parts: list (2)", "the tab follows the page's title");
        let _ = std::fs::remove_dir_all(dir);
    }

    // Only where panics unwind (`cargo test`, the `contained` profile): elsewhere they abort.
    #[cfg(panic = "unwind")]
    #[test]
    fn a_page_that_panics_the_engine_is_shown_as_crashed_and_the_rest_carries_on() {
        // The page replaces the text box being typed in from inside its own input event, which
        // the engine does not survive (a node it still holds has lost its place in the layout).
        let (mut browser, path) = browser(
            "<!doctype html><title>Fragile</title><body><div id='view'><input id='box'></div>\
             <script>\
               const view = document.getElementById('view');\
               view.addEventListener('input', () => {\
                 view.innerHTML = '<input id=\"box\">';\
                 document.getElementById('box').focus();\
               });\
             </script>",
        );
        key(&mut browser, Key::Character("t".into()), Modifiers::CONTROL);
        key(&mut browser, Key::Named(NamedKey::Tab), Modifiers::CONTROL);
        let input = middle_of_first(&browser, "#box");
        click(&mut browser, input);
        let event = BlitzKeyEvent {
            key: Key::Character("g".into()),
            code: Code::Unidentified,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: Some("g".into()),
        };
        send(&mut browser, UiEventData::KeyDown(event));

        if active(&browser).title == "Page crashed" {
            assert_eq!(text_of(&browser, "what"), "This page crashed");
        } else {
            // The engine has been fixed upstream: the page simply works.
            assert_eq!(active(&browser).title, "Fragile");
        }
        assert_eq!(browser.tabs.len(), 2, "the other tab is untouched");
        key(&mut browser, Key::Named(NamedKey::F5), Modifiers::empty());
        settle(&mut browser);
        assert_eq!(active(&browser).title, "Fragile", "and a reload brings the page back");
        let _ = std::fs::remove_file(path);
    }
}
