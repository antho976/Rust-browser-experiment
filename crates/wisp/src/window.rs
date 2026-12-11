//! The window: a toolbar document that hosts the page as a sub-document.
//!
//! The toolbar is itself a page the engine renders, so the browser's own interface costs no
//! second UI toolkit. Painting is on the CPU into a shared-memory buffer: no GPU context, whose
//! driver alone costs tens of MiB and a steady stream of wakeups at rest.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::task::Waker;

use anyrender_vello_cpu::VelloCpuWindowRenderer;
use blitz_dom::{
    BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig, EventDriver, EventHandler,
    NodeId, NoopEventHandler, QualName, local_name, ns,
};
use blitz_html::HtmlDocument;
use blitz_shell::{BlitzApplication, BlitzShellProxy, WindowConfig, create_default_event_loop};
use blitz_traits::events::{DomEvent, DomEventData, EventState, UiEvent, UiEventData};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, Request};
use keyboard_types::{Key, Modifiers, NamedKey};
use url::Url;
use winit::dpi::LogicalSize;
use winit::monitor::Fullscreen;
use winit::window::WindowAttributes;

use crate::page::Net;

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
        VelloCpuWindowRenderer::new(),
        attributes,
    ));
    event_loop.run_app(Box::new(app)).map_err(|e| e.to_string())
}

/// Something the toolbar or the page asked for.
enum Action {
    /// Load what is typed in the URL bar.
    Go,
    Back,
    Forward,
    Reload,
    FocusUrl,
    /// Write what the window shows to the path in `WISP_SHOT` (for tests in a hidden compositor).
    Shot,
}

/// How a load relates to history.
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
    /// A link was followed or a form submitted inside the page.
    Navigate(Url),
    Fetched { generation: u64, kind: Kind, asked: Url, result: Result<(String, Bytes), String> },
}

#[derive(Clone, Copy)]
struct Ids {
    back: NodeId,
    forward: NodeId,
    reload: NodeId,
    url: NodeId,
    progress: NodeId,
    page: NodeId,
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

struct Links {
    tx: Mutex<Sender<Msg>>,
    wake: Wake,
}

impl NavigationProvider for Links {
    fn navigate_to(&self, options: NavigationOptions) {
        let _ = self.tx.lock().unwrap().send(Msg::Navigate(options.url));
        self.wake.wake();
    }
}

struct Browser {
    chrome: BaseDocument,
    ids: Ids,
    net: Net,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Wake,
    links: Arc<Links>,
    history: Vec<Url>,
    at: usize,
    /// Counts loads, so an answer to a load that has been superseded is dropped.
    generation: u64,
}

impl Browser {
    fn new(net: Net, start: Url) -> Self {
        let chrome: BaseDocument =
            HtmlDocument::from_html(include_str!("chrome.html"), DocumentConfig::default()).into();
        let id = |name: &str| chrome.get_element_by_id(name).expect("chrome.html has this id");
        let ids = Ids {
            back: id("back"),
            forward: id("forward"),
            reload: id("reload"),
            url: id("url"),
            progress: id("progress"),
            page: id("page"),
        };
        let (tx, rx) = mpsc::channel();
        let wake = Wake::default();
        let links = Arc::new(Links { tx: Mutex::new(tx.clone()), wake: wake.clone() });
        let mut browser = Self {
            chrome,
            ids,
            net,
            tx,
            rx,
            wake,
            links,
            history: Vec::new(),
            at: 0,
            generation: 0,
        };
        browser.load(start, Kind::Push);
        browser
    }

    /// Start fetching `url`. The page on screen stays until the answer arrives.
    fn load(&mut self, url: Url, kind: Kind) {
        self.generation += 1;
        let generation = self.generation;
        self.set_url_text(url.as_str());
        self.set_loading(true);

        let provider = Arc::clone(&self.net.provider);
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        self.net.runtime.spawn(async move {
            let result = provider
                .fetch_async(Request::get(url.clone()))
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Fetched { generation, kind, asked: url, result });
            wake.wake();
        });
    }

    fn show(&mut self, kind: Kind, asked: Url, result: Result<(String, Bytes), String>) {
        let (url, html) = match result {
            Ok((final_url, body)) => {
                let url = Url::parse(&final_url).unwrap_or(asked);
                (url, String::from_utf8_lossy(&body).into_owned())
            }
            Err(error) => {
                let html = error_page(asked.as_str(), &error);
                (asked, html)
            }
        };

        // Parsing happens here, on the window's thread: tens of milliseconds for a large page.
        let page = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                base_url: Some(url.to_string()),
                net_provider: Some(self.net.for_documents()),
                navigation_provider: Some(Arc::clone(&self.links) as _),
                shell_provider: Some(Arc::clone(&self.chrome.shell_provider)),
                ..Default::default()
            },
        );
        let title = page.find_title_node().map(|node| node.text_content());
        self.chrome.mutate().set_sub_document(self.ids.page, Box::new(page));

        match kind {
            Kind::Push => {
                self.history.truncate(if self.history.is_empty() { 0 } else { self.at + 1 });
                self.history.push(url.clone());
                self.at = self.history.len() - 1;
            }
            Kind::Jump(index) => {
                self.at = index;
                self.history[index] = url.clone();
            }
            Kind::Reload => {}
        }

        self.set_url_text(url.as_str());
        self.set_loading(false);
        self.set_enabled(self.ids.back, self.at > 0);
        self.set_enabled(self.ids.forward, self.at + 1 < self.history.len());
        let title = title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| url.to_string());
        self.chrome.shell_provider.set_window_title(format!("{} - Wisp", title.trim()));
    }

    /// A link to another place in the page on screen scrolls there; nothing is fetched.
    fn scroll_within_page(&mut self, url: &Url) -> bool {
        let (Some(current), Some(fragment)) = (self.history.get(self.at), url.fragment()) else {
            return false;
        };
        let without_fragment = |url: &Url| {
            let mut url = url.clone();
            url.set_fragment(None);
            url
        };
        if without_fragment(current) != without_fragment(url) {
            return false;
        }
        let Some(page) = self.chrome.get_node_mut(self.ids.page).and_then(|host| host.subdoc_mut())
        else {
            return false;
        };
        page.inner_mut().scroll_to_fragment(fragment);

        self.history.truncate(self.at + 1);
        self.history.push(url.clone());
        self.at += 1;
        self.set_url_text(url.as_str());
        self.set_enabled(self.ids.back, true);
        self.set_enabled(self.ids.forward, false);
        self.chrome.shell_provider.request_redraw();
        true
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Go => {
                if let Some(url) = crate::address::from_typed(&self.url_text()) {
                    self.load(url, Kind::Push);
                }
            }
            Action::Back if self.at > 0 => {
                let index = self.at - 1;
                self.load(self.history[index].clone(), Kind::Jump(index));
            }
            Action::Forward if self.at + 1 < self.history.len() => {
                let index = self.at + 1;
                self.load(self.history[index].clone(), Kind::Jump(index));
            }
            Action::Reload => {
                if let Some(url) = self.history.get(self.at).cloned() {
                    self.load(url, Kind::Reload);
                }
            }
            Action::FocusUrl => {
                self.chrome.set_focus_to(self.ids.url);
            }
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
            Action::Back | Action::Forward => {}
        }
    }

    #[cfg(test)]
    fn loading(&self) -> bool {
        let node = self.chrome.get_node(self.ids.progress).unwrap();
        node.attr(local_name!("class")) == Some("on")
    }

    fn url_text(&self) -> String {
        self.chrome
            .get_node(self.ids.url)
            .and_then(|node| node.element_data())
            .and_then(|el| el.text_input_data())
            .map(|input| input.editor.raw_text().to_string())
            .unwrap_or_default()
    }

    fn set_url_text(&mut self, text: &str) {
        self.chrome.mutate().set_attribute(self.ids.url, attr(local_name!("value")), text);
    }

    fn set_loading(&mut self, on: bool) {
        let value = if on { "on" } else { "" };
        self.chrome.mutate().set_attribute(self.ids.progress, attr(local_name!("class")), value);
    }

    fn set_enabled(&mut self, node: NodeId, enabled: bool) {
        let name = attr(local_name!("disabled"));
        let mut mutator = self.chrome.mutate();
        if enabled {
            mutator.clear_attribute(node, name);
        } else {
            mutator.set_attribute(node, name, "");
        }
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
        if let UiEventData::KeyDown(key) = &event.data
            && let Some(action) = shortcut(&key.key, key.modifiers)
        {
            actions.push(action);
        } else {
            let handler = ChromeEvents { ids: self.ids, actions: &mut actions, url_enter: false };
            let mut driver = EventDriver::new(&mut self.chrome, handler);
            driver.handle_ui_event(event);
        }
        for action in actions {
            self.act(action);
        }
    }

    fn poll(&mut self, task_context: Option<std::task::Context<'_>>) -> bool {
        if let Some(cx) = task_context {
            let mut slot = self.wake.0.lock().unwrap();
            if slot.is_none() {
                *slot = Some(cx.waker().clone());
            }
        }

        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                Msg::Navigate(url) => {
                    if !self.scroll_within_page(&url) {
                        self.load(url, Kind::Push);
                    }
                }
                Msg::Fetched { generation, kind, asked, result } => {
                    if generation == self.generation {
                        self.show(kind, asked, result);
                    }
                }
            }
        }

        if self.chrome.has_pending_events() {
            EventDriver::new(&mut self.chrome, NoopEventHandler).flush_pending_events();
            changed = true;
        }
        changed
    }
}

/// Watches events in the toolbar document for the few the browser itself acts on.
struct ChromeEvents<'a> {
    ids: Ids,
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
                if chain.contains(&self.ids.back) {
                    self.actions.push(Action::Back);
                } else if chain.contains(&self.ids.forward) {
                    self.actions.push(Action::Forward);
                } else if chain.contains(&self.ids.reload) {
                    self.actions.push(Action::Reload);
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

fn shortcut(key: &Key, modifiers: Modifiers) -> Option<Action> {
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    let alt = modifiers.contains(Modifiers::ALT);
    match key {
        Key::Character(c) if ctrl && c.eq_ignore_ascii_case("l") => Some(Action::FocusUrl),
        Key::Character(c) if ctrl && c.eq_ignore_ascii_case("r") => Some(Action::Reload),
        Key::Named(NamedKey::F5) => Some(Action::Reload),
        Key::Named(NamedKey::F12) if std::env::var_os("WISP_SHOT").is_some() => Some(Action::Shot),
        Key::Named(NamedKey::ArrowLeft) if alt => Some(Action::Back),
        Key::Named(NamedKey::ArrowRight) if alt => Some(Action::Forward),
        _ => None,
    }
}

fn attr(local: blitz_dom::LocalName) -> QualName {
    QualName::new(None, ns!(), local)
}

fn error_page(url: &str, error: &str) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        "<!doctype html><title>Could not load</title>\
         <body style=\"font: 15px/1.5 system-ui, sans-serif; margin: 4em auto; max-width: 36em; color: #27272a\">\
         <h1 style=\"font-size: 1.4em\">This page could not be loaded</h1>\
         <p style=\"word-break: break-all\">{}</p><p style=\"color: #71717a\">{}</p></body>",
        escape(url),
        escape(error)
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use blitz_traits::events::{
        BlitzPointerEvent, BlitzPointerId, BlitzWheelDelta, BlitzWheelEvent, BlitzWheelPhase,
        BlitzWheelSource, MouseEventButton, MouseEventButtons, PointerCoords,
    };
    use blitz_traits::net::NetWaker;
    use blitz_traits::shell::{ColorScheme, Viewport};
    use blitz_traits::time::Timestamp;

    use super::*;

    struct NoWake;
    impl NetWaker for NoWake {
        fn wake(&self, _doc: usize) {}
    }

    /// A browser with no window, showing `html`, laid out at 1000x700.
    fn browser(html: &str) -> (Browser, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("wisp-test-{}-{:p}.html", std::process::id(), html));
        std::fs::write(&path, html).unwrap();
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), Url::from_file_path(&path).unwrap());
        browser.chrome.set_viewport(Viewport::new(1000, 700, 1.0, ColorScheme::Light));
        settle(&mut browser);
        (browser, path)
    }

    /// Run the browser's queue until the page it is loading is on screen, then lay out.
    fn settle(browser: &mut Browser) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let was = browser.generation;
        let mut shown = false;
        while !shown && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            shown = browser.poll(None) && browser.generation == was && !browser.loading();
        }
        assert!(shown, "the page never arrived");
        browser.chrome.resolve_at_frame_time();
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
        browser.chrome.resolve_at_frame_time();
    }

    fn page_scroll(browser: &Browser) -> f64 {
        let host = browser.chrome.get_node(browser.ids.page).unwrap();
        host.subdoc().expect("a page is shown").inner().viewport_scroll().y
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
        browser.chrome.resolve_at_frame_time();
        assert!(browser.chrome.get_node(browser.ids.page).unwrap().subdoc().is_some());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(css);
    }

    #[test]
    fn a_link_into_the_same_page_scrolls_without_loading() {
        let (mut browser, path) = browser(
            "<!doctype html><body><div style='height:3000px'>top</div><h2 id='end'>End</h2>\
             <div style='height:3000px'></div>",
        );
        let loads = browser.generation;
        let mut target = Url::from_file_path(&path).unwrap();
        target.set_fragment(Some("end"));
        browser.links.navigate_to(NavigationOptions::new(target.clone(), None, 0));
        browser.poll(None);
        browser.chrome.resolve_at_frame_time();

        assert_eq!(browser.generation, loads, "nothing was fetched");
        assert!(page_scroll(&browser) >= 3000.0, "scrolled to the heading");
        assert_eq!(browser.url_text(), target.as_str());
        assert_eq!(browser.history.len(), 2);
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
}
