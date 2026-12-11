//! The window: a toolbar document that hosts each tab's page as a sub-document.
//!
//! The toolbar is itself a page the engine renders, so the browser's own interface costs no
//! second UI toolkit. Painting is on the CPU into a shared-memory buffer: no GPU context, whose
//! driver alone costs tens of MiB and a steady stream of wakeups at rest.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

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
use blitz_traits::net::Bytes;
use blitz_traits::shell::Viewport;
use blitz_traits::time::Timestamp;
use keyboard_types::{Key, Modifiers, NamedKey};
use url::Url;
use anyrender::WindowRenderer as _;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::monitor::Fullscreen;
use winit::window::{WindowAttributes, WindowId};

use crate::page::Net;
use crate::find::Match;
use crate::script::{self, PageDoc, Parsed, Scripted};

pub fn run(start: Url, width: u32, height: u32, fullscreen: bool, cache: Option<std::path::PathBuf>) -> Result<(), String> {
    let event_loop = create_default_event_loop();
    let (proxy, events) = BlitzShellProxy::new(event_loop.create_proxy());

    // A resource landing asks the window to redraw; the redraw's resolve picks it up.
    let net = Net::with_cache(Arc::new(proxy.clone()), cache);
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
    event_loop.run_app(Box::new(Paced(app))).map_err(|e| e.to_string())
}

/// The shell's application, with painting kept to the screen's pace.
///
/// The shell paints as soon as anything asks for a redraw, and nothing in it ever waits for
/// the screen: a wheel sending 60 events a second, with the pointer's own events between them,
/// got 77 to 91 frames painted a second on a 60 Hz output, and an animation would have been
/// painted as fast as the CPU could paint. On Wayland, telling winit that a frame is about to
/// be shown makes it hold the next redraw until the compositor says the last one was: one
/// paint per refresh at most, and none while the window is out of sight. Elsewhere the call
/// does nothing (`docs/perf/PACING-2026-12-10.md`).
struct Paced(BlitzApplication<VelloCpuWindowRenderer>);

impl ApplicationHandler for Paced {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.0.can_create_surfaces(event_loop);
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.0.destroy_surfaces(event_loop);
    }

    fn resumed(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.0.resumed(event_loop);
    }

    fn suspended(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.0.suspended(event_loop);
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::RedrawRequested)
            && let Some(view) = self.0.windows.get(&window_id)
            // Only when this redraw will put a frame on screen: the compositor answers a
            // frame that is shown, and a wait for one that never is would never end. These
            // are the shell's own conditions for painting.
            && view.renderer.is_active()
            && view.is_visible
            && !view.doc.inner().has_pending_critical_resources()
        {
            view.window.pre_present_notify();
        }
        self.0.window_event(event_loop, window_id, event);
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.0.proxy_wake_up(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.0.about_to_wait(event_loop);
    }
}

/// Whether a page is read, and laid out if it runs no scripts, away from the window's thread.
/// `WISP_LOAD_THREAD=0` does it all on the window's thread, as before, to measure against.
fn load_thread() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WISP_LOAD_THREAD").is_none_or(|v| v != "0"))
}

/// As much stack as the window's own thread has: style and layout recurse as deep as the page
/// nests. Address space only; what is resident is what the deepest page so far touched.
const PAGE_STACK: usize = 8 << 20;

/// How long a page with no scripts waits for its stylesheets before it is handed over without
/// them. They are restyled into it when they land, as before.
const STYLE_WAIT: Duration = Duration::from_secs(3);

const BROKE: &str = "Something in this page broke the engine while it was being read.";

/// What a page's document is made from, apart from its bytes.
struct Makings {
    net: Arc<dyn blitz_traits::net::NetProvider>,
    links: Arc<Links>,
}

/// The address a fetch ended at and the markup to show for it: the page's, or one that says
/// why there is none.
fn landed(asked: Url, result: Result<(String, Bytes), String>) -> (Url, String) {
    match result {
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
    }
}

/// The size of the place pages are shown in, once the window has had a frame to say.
type Area = Arc<Mutex<Option<Viewport>>>;

/// What the page thread is asked to do.
enum Work {
    /// A fetch has ended: read what came. `again` is this queue, for the page's resources to
    /// say they have landed on.
    Read(Box<Reading>),
    /// Something a page here is waiting for has landed, or the window has a size.
    Landed,
    /// The window has let go of a page.
    Tidy,
}

struct Reading {
    ticket: Ticket,
    asked: Url,
    result: Result<(String, Bytes), String>,
    makings: Makings,
    again: Sender<Work>,
}

/// Which load a page answers.
struct Ticket {
    tab: u64,
    generation: u64,
    kind: Kind,
}

/// Everything about showing a page that does not need the window's thread: decoding, reading
/// the markup and, for a page that runs no scripts, laying it out once its stylesheets are in.
/// Before this, a page arriving held the window still for as long as all of that took
/// (`docs/perf/ARRIVAL-2026-12-10.md`).
///
/// One thread for the life of the browser, started by the first page asked for and asleep
/// between pages. Not a thread per page: the allocator keeps memory per thread, and pages made
/// on threads that are gone left more of it behind with every page (the same file has the
/// numbers). Not the network runtime's blocking pool: the disk cache reads through its four
/// threads, and a page here may be waiting for a stylesheet from the disk cache.
fn page_thread(work: Receiver<Work>, back: Sender<Msg>, wake: Wake, area: Area) {
    let mut waiting: Vec<(Instant, Ticket, Url, script::Markup)> = Vec::new();
    let send = |msg| {
        let _ = back.send(msg);
        wake.wake();
    };
    let broke = |ticket: Ticket, asked: Url| {
        let Ticket { tab, generation, kind } = ticket;
        Msg::Fetched { tab, generation, kind, asked, result: Err(BROKE.into()) }
    };
    loop {
        // Asleep until there is work, or until the page that has waited longest has waited
        // long enough. When the browser and its pages are gone, so is the queue.
        let got = match waiting.iter().map(|page| page.0).min() {
            None => match work.recv() {
                Ok(work) => Some(work),
                Err(_) => return,
            },
            Some(deadline) => match work.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(work) => Some(work),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            },
        };
        match got {
            Some(Work::Read(reading)) => {
                let Reading { ticket, asked, result, makings, again } = *reading;
                // A panic unwinds only in the `contained` profile; there the tab says so.
                match catch_unwind(AssertUnwindSafe(|| read(asked.clone(), result, makings, again))) {
                    Ok((url, markup)) => waiting.push((Instant::now() + STYLE_WAIT, ticket, url, markup)),
                    Err(_) => send(broke(ticket, asked)),
                }
            }
            Some(Work::Tidy) => crate::tidy_memory(),
            Some(Work::Landed) | None => {}
        }
        let mut at = 0;
        while at < waiting.len() {
            let late = Instant::now() >= waiting[at].0;
            let size = area.lock().unwrap().clone();
            match catch_unwind(AssertUnwindSafe(|| waiting[at].3.lay_out(size.as_ref()))) {
                Ok(false) if !late => at += 1,
                Ok(_) => {
                    let (_, Ticket { tab, generation, kind }, url, markup) = waiting.swap_remove(at);
                    send(Msg::Prepared { tab, generation, kind, url, markup });
                }
                Err(_) => {
                    let (_, ticket, url, markup) = waiting.swap_remove(at);
                    // Half laid out, and not safe to take apart.
                    std::mem::forget(markup);
                    send(broke(ticket, url));
                }
            }
        }
    }
}

fn read(asked: Url, result: Result<(String, Bytes), String>, makings: Makings, again: Sender<Work>) -> (Url, script::Markup) {
    let (url, text) = landed(asked, result);
    let landed: crate::page::Landed = Arc::new(move || {
        // Long after the page was handed over this still fires, for a picture say: one send
        // that the thread wakes for and finds nothing to do.
        let _ = again.send(Work::Landed);
    });
    let markup = script::read(
        &text,
        DocumentConfig {
            // No size yet either: `Markup::lay_out` is told it.
            base_url: Some(url.to_string()),
            net_provider: Some(crate::page::telling(makings.net, landed)),
            navigation_provider: Some(makings.links as _),
            // No shell yet: `Markup::join` gives it the window's when it gets there.
            font_ctx: crate::fonts::for_document(),
            ..Default::default()
        },
    );
    (url, markup)
}

/// Wakes the measuring loop below the way the event loop's proxy wakes the window.
struct Knock(Mutex<Sender<()>>);

impl std::task::Wake for Knock {
    fn wake(self: Arc<Self>) {
        let _ = self.0.lock().unwrap().send(());
    }
}

/// `--headless --arrival`: what a page arriving costs the thread the window lives on, measured
/// on the window's own code with no window. A blank tab is opened, laid out and painted; then
/// the tab goes to `url`, and from there every turn of the loop is timed as the event loop
/// would run it: the poll that takes messages in, then the frame (lay out, paint) if anything
/// changed. Nothing else can happen on that thread during a turn: no key, no scroll, no paint.
/// `longest_ms` is the worst of them, `busy_ms` their sum, `shown_ms` the time from asking to
/// the end of the first frame with the page in it.
pub fn arrival(url: Url, width: u32, height: u32, scale: f32, loads: u32, screenshot: Option<String>) -> Result<(), String> {
    let (tx, woken) = mpsc::channel::<()>();
    let landed = Mutex::new(tx.clone());
    let net = Net::new(Arc::new(move |_doc: usize| {
        let _ = landed.lock().unwrap().send(());
    }));
    let waker = Waker::from(Arc::new(Knock(Mutex::new(tx))));
    let mut browser = Browser::new(net, Url::parse(BLANK).expect("about:blank is a URL"));
    browser.chrome.set_viewport(Viewport::new(width, height, scale, blitz_traits::shell::ColorScheme::Light));
    let clock = Instant::now();
    let frame = |browser: &mut Browser| {
        let now = Timestamp::from_duration(clock.elapsed());
        browser.resolve_and_settle(now, Some(&waker));
        crate::headless::paint(&mut browser.chrome, width, height, scale as f64);
    };
    browser.poll(Some(Context::from_waker(&waker)));
    frame(&mut browser);

    let ms = |from: Instant| from.elapsed().as_secs_f64() * 1e3;
    let (mut busy, mut shown, mut turns, mut longest_poll, mut longest_frame) = (0f64, 0f64, 0u32, 0f64, 0f64);
    for _ in 0..loads {
        let asked = Instant::now();
        browser.load(0, url.clone(), Kind::Reload);
        // Asking is a turn too.
        (busy, shown, turns, longest_poll, longest_frame) = (ms(asked), 0.0, 1, ms(asked), 0.0);
        loop {
            // Idle when the page is in, nothing is on the wire and nothing woke the loop for a
            // while: a timer the page set for later is not part of its arrival.
            let quiet = !browser.tabs[0].loading && browser.net.provider.is_empty();
            match woken.recv_timeout(Duration::from_millis(if quiet { 40 } else { 5000 })) {
                Ok(()) => while woken.try_recv().is_ok() {},
                Err(_) if quiet => break,
                Err(_) => return Err("the page never arrived".into()),
            }
            turns += 1;
            let was_loading = browser.tabs[0].loading;
            let began = Instant::now();
            browser.poll(Some(Context::from_waker(&waker)));
            let polled = ms(began);
            let began = Instant::now();
            frame(&mut browser);
            let framed = ms(began);
            longest_poll = longest_poll.max(polled);
            longest_frame = longest_frame.max(framed);
            busy += polled + framed;
            if was_loading && !browser.tabs[0].loading {
                shown = ms(asked);
            }
        }
    }
    let usage = crate::stats::usage();
    if let Some(path) = screenshot {
        browser.resolve_and_settle(Timestamp::from_duration(clock.elapsed()), Some(&waker));
        let pixels = crate::headless::paint(&mut browser.chrome, width, height, scale as f64);
        crate::headless::write_png(std::path::Path::new(&path), &pixels, width, height)?;
    }
    let longest = longest_poll.max(longest_frame);
    println!(
        "{{\"shown_ms\":{shown:.2},\"longest_ms\":{longest:.2},\"longest_poll_ms\":{longest_poll:.2},\"longest_frame_ms\":{longest_frame:.2},\"busy_ms\":{busy:.2},\"turns\":{turns},\"anon_kib\":{},\"threads\":{},\"title\":{:?}}}",
        usage.anon_kib, usage.threads, browser.tabs[0].title,
    );
    Ok(())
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
    /// Give up on the load in progress and keep the page on screen.
    Stop,
    /// Open the find bar, or go back to it.
    Find,
    /// The text in the find bar changed.
    FindChanged,
    /// The match this many places on, wrapping.
    FindStep(isize),
    FindClose,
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
    /// A page fetched and read away from the window's thread and, if it runs no scripts, laid
    /// out there too.
    Prepared { tab: u64, generation: u64, kind: Kind, url: Url, markup: script::Markup },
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
    /// The text node inside the reload button: it reads as "stop" while a page loads.
    reload_mark: NodeId,
    url: NodeId,
    find: NodeId,
    find_text: NodeId,
    /// The text node that says "3 of 17".
    find_count: NodeId,
    find_prev: NodeId,
    find_next: NodeId,
    find_close: NodeId,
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
    /// What the find bar found in this tab's page, and which match is on show.
    found: Vec<Match>,
    found_at: usize,
    /// The page changed under an open find bar: search again once it is laid out.
    refind: bool,
}

struct Browser {
    chrome: BaseDocument,
    ids: Ids,
    net: Net,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Wake,
    /// The page thread's queue, once a page has been asked for.
    reader: Option<Sender<Work>>,
    /// The size of the place pages are shown in, as of the last frame.
    page_area: Area,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u64,
    find_on: bool,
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
        let mut chrome: BaseDocument =
            HtmlDocument::from_markup(
                include_str!("chrome.html"),
                DocumentConfig { font_ctx: crate::fonts::for_document(), ..Default::default() },
            )
            .into();
        let id = |name: &str| chrome.get_element_by_id(name).expect("chrome.html has this id");
        let (reload, find_count_holder) = (id("reload"), id("findcount"));
        let mut ids = Ids {
            tabs: id("tabs"),
            new_tab: id("newtab"),
            back: id("back"),
            forward: id("forward"),
            reload,
            reload_mark: chrome.get_node(reload).expect("the reload button").children[0],
            url: id("url"),
            find: id("find"),
            find_text: id("findtext"),
            find_count: find_count_holder,
            find_prev: id("findprev"),
            find_next: id("findnext"),
            find_close: id("findclose"),
            progress: id("progress"),
            pages: id("pages"),
        };
        let mut dom = chrome.mutate();
        ids.find_count = dom.create_text_node("");
        dom.append_children(find_count_holder, &[ids.find_count]);
        drop(dom);
        let (tx, rx) = mpsc::channel();
        let mut browser = Self {
            chrome,
            ids,
            net,
            tx,
            rx,
            wake: Wake::default(),
            reader: None,
            page_area: Area::default(),
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            find_on: false,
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
            found: Vec::new(),
            found_at: 0,
            refind: false,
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
        if self.find_on {
            self.chrome.set_focus_to(self.ids.find_text);
            self.find_changed();
        }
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
        dom.set_node_text(self.ids.reload_mark, if loading { "\u{d7}" } else { "\u{21bb}" });
        dom.set_attribute(self.ids.reload, attr(local_name!("title")), if loading { "Stop" } else { "Reload" });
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
                font_ctx: crate::fonts::for_document(),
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
        let (id, generation, label) = (tab.id, tab.generation, tab.label);

        if url.as_str() != BLANK {
            // The page on screen stays until the new one arrives; the tab says what is coming.
            self.chrome.mutate().set_node_text(label, "Loading\u{2026}");
        }
        if url.as_str() == BLANK {
            self.show(index, kind, url, Ok((BLANK.to_string(), Bytes::new())));
            return;
        }
        if index == self.active {
            self.describe();
        }

        // What the page's document needs from this thread, taken now: the rest of its making
        // happens off it.
        let elsewhere = self.reader().map(|reader| {
            let makings = Makings {
                net: self.net.for_documents(),
                links: Arc::clone(&self.tabs[index].links),
            };
            (reader, makings)
        });
        let provider = Arc::clone(&self.net.provider);
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        self.net.runtime.spawn(async move {
            let result = provider
                .fetch_async(crate::page::document_request(url.clone(), matches!(kind, Kind::Reload)))
                .await
                .map_err(|e| e.to_string());
            match elsewhere {
                Some((reader, makings)) => {
                    let ticket = Ticket { tab: id, generation, kind };
                    let again = reader.clone();
                    let _ = reader.send(Work::Read(Box::new(Reading { ticket, asked: url, result, makings, again })));
                }
                None => {
                    let _ = tx.send(Msg::Fetched { tab: id, generation, kind, asked: url, result });
                    wake.wake();
                }
            }
        });
    }

    /// The page thread's queue, starting the thread if this is the first page. None when pages
    /// are read on the window's thread: by `WISP_LOAD_THREAD=0`, or because no thread could be
    /// started.
    fn reader(&mut self) -> Option<Sender<Work>> {
        if !load_thread() {
            return None;
        }
        if self.reader.is_none() {
            let (queue, work) = mpsc::channel();
            let (back, wake, area) = (self.tx.clone(), self.wake.clone(), Arc::clone(&self.page_area));
            let started = std::thread::Builder::new()
                .name("wisp-page".into())
                .stack_size(PAGE_STACK)
                .spawn(move || page_thread(work, back, wake, area));
            self.reader = started.is_ok().then_some(queue);
        }
        self.reader.clone()
    }

    /// A page has just been let go of. Its memory belongs to the thread that made it, which
    /// only gives memory back when it next has something to do: this is something to do.
    fn tidy(&self) {
        if let Some(reader) = &self.reader {
            let _ = reader.send(Work::Tidy);
        }
        crate::tidy_memory();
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

    /// Read a fetched page on this thread and show it: for `about:blank`, for a page that
    /// could not be read elsewhere, and for `WISP_LOAD_THREAD=0`.
    fn show(&mut self, index: usize, kind: Kind, asked: Url, result: Result<(String, Bytes), String>) {
        let (url, markup) = landed(asked, result);
        let parsed = script::parse(
            &markup,
            DocumentConfig {
                // A page's scripts run before it is laid out, and ask how wide the window is.
                viewport: Some(self.page_viewport(index)),
                base_url: Some(url.to_string()),
                net_provider: Some(self.net.for_documents()),
                navigation_provider: Some(Arc::clone(&self.tabs[index].links) as _),
                shell_provider: Some(Arc::clone(&self.chrome.shell_provider)),
                font_ctx: crate::fonts::for_document(),
                ..Default::default()
            },
        );
        self.arrive(index, kind, url, parsed);
    }

    /// A page has been read: show it, or fetch the scripts it names first.
    fn arrive(&mut self, index: usize, kind: Kind, url: Url, parsed: Parsed) {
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

    /// The size a tab's page will be shown at: its place in the window if that has been laid
    /// out, else the window.
    fn page_viewport(&self, index: usize) -> Viewport {
        let window = self.chrome.viewport();
        let scale = window.scale();
        let place = self.chrome.get_node(self.tabs[index].host).map(|host| host.final_layout().size);
        let size = match place {
            Some(size) if size.width >= 1.0 && size.height >= 1.0 => {
                ((size.width * scale) as u32, (size.height * scale) as u32)
            }
            _ => window.window_size,
        };
        Viewport::new(size.0, size.1, window.hidpi_scale, window.color_scheme)
    }

    fn run_and_present(&mut self, index: usize, kind: Kind, url: Url, scripted: Box<Scripted>, sources: HashMap<Url, String>) {
        let wake = self.wake.clone();
        let (page, ran) = scripted.run(sources, self.net.for_scripts(), Arc::new(move || wake.wake()));
        self.tabs[index].js_errors = ran.errors;
        self.present(index, kind, url, page);
    }

    /// Put a page that is ready on screen, and make the tab's history and toolbar say so.
    fn present(&mut self, index: usize, kind: Kind, url: Url, page: PageDoc) {
        let title = page.inner().find_title_node().map(|node| node.text_content());
        let (host, label) = (self.tabs[index].host, self.tabs[index].label);
        self.chrome.mutate().set_sub_document(host, page.boxed());
        self.tidy();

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
        tab.found.clear();
        tab.refind = true;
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
        let focus = self.chrome.get_focussed_node_id();
        if focus == Some(self.ids.url) || focus == Some(self.ids.find_text) {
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
            Action::Stop => self.stop(index),
            Action::Find => {
                self.find_on = true;
                self.chrome.mutate().set_attribute(self.ids.find, attr(local_name!("class")), "on");
                self.chrome.set_focus_to(self.ids.find_text);
                self.find_changed();
            }
            Action::FindChanged => self.find_changed(),
            Action::FindStep(by) => {
                let tab = &mut self.tabs[index];
                if !tab.found.is_empty() {
                    tab.found_at = (tab.found_at as isize + by).rem_euclid(tab.found.len() as isize) as usize;
                }
                self.find_show();
            }
            Action::FindClose => {
                self.find_on = false;
                self.chrome.mutate().set_attribute(self.ids.find, attr(local_name!("class")), "");
                self.chrome.clear_focus();
                self.tabs[index].found.clear();
                self.find_show();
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
        }
    }

    /// Give up on a tab's load. The page that was on screen is still there and stays.
    fn stop(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        if !tab.loading {
            return;
        }
        tab.generation += 1;
        tab.loading = false;
        tab.waiting = None;
        tab.address = tab.history.get(tab.at).map_or(String::new(), |entry| entry.url.to_string());
        let (label, title) = (tab.label, if tab.title.is_empty() { "New tab".to_string() } else { tab.title.clone() });
        self.chrome.mutate().set_node_text(label, &title);
        if index == self.active {
            self.describe();
        }
    }

    // ---- find in page

    /// Search the page on screen for what the find bar says, and show the first match at or
    /// below where the page is scrolled to.
    fn find_changed(&mut self) {
        let query = self.input_text(self.ids.find_text);
        let index = self.active;
        let host = self.tabs[index].host;
        let (found, at) = match self.chrome.get_node(host).and_then(|host| host.subdoc()) {
            Some(page) => {
                let page = page.inner();
                let found = crate::find::search(&page, &query);
                let top = page.viewport_scroll().y;
                let at = found
                    .iter()
                    .position(|found| crate::find::place(&page, found).is_some_and(|(y, _)| y >= top))
                    .unwrap_or(0);
                (found, at)
            }
            None => (Vec::new(), 0),
        };
        let tab = &mut self.tabs[index];
        tab.found = found;
        tab.found_at = at;
        tab.refind = false;
        self.find_show();
    }

    /// Select the match on show in the page, bring it into view, and say which one it is.
    fn find_show(&mut self) {
        let index = self.active;
        let tab = &mut self.tabs[index];
        let found = tab.found.get(tab.found_at).copied();
        let count = match found {
            Some(_) => format!("{} of {}", tab.found_at + 1, tab.found.len()),
            None if self.find_on && !self.input_text(self.ids.find_text).is_empty() => "No matches".to_string(),
            None => String::new(),
        };
        self.chrome.mutate().set_node_text(self.ids.find_count, &count);

        let tab = &mut self.tabs[index];
        if found.is_some() {
            // Finding something outranks a scroll the page was waiting to be given.
            tab.restore = None;
        }
        let host = tab.host;
        if let Some(page) = self.chrome.get_node_mut(host).and_then(|host| host.subdoc_mut()) {
            let mut page = page.inner_mut();
            match found {
                Some(found) => {
                    page.set_text_selection(found.block, found.start, found.block, found.end);
                    if let Some((top, height)) = crate::find::place(&page, &found) {
                        let view = page.viewport().window_size.1 as f64 / page.viewport().scale_f64();
                        let now = page.viewport_scroll().y;
                        if top < now + 20.0 || top + height > now + view - 20.0 {
                            let target = (top - view / 3.0).max(0.0);
                            page.scroll_viewport_by(0.0, now - target);
                        }
                    }
                }
                None => page.clear_text_selection(),
            }
        }
        self.chrome.shell_provider.request_redraw();
    }

    fn url_text(&self) -> String {
        self.input_text(self.ids.url)
    }

    fn input_text(&self, input: NodeId) -> String {
        self.chrome
            .get_node(input)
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
                Msg::Prepared { tab, generation, kind, url, mut markup } => {
                    if let Some(index) = self.index_of(tab)
                        && self.tabs[index].generation == generation
                    {
                        markup.join(Arc::clone(&self.chrome.shell_provider), self.page_viewport(index));
                        // The engine for a page with scripts starts here, where it will run.
                        self.arrive(index, kind, url, markup.finish());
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
            // Escape closes the find bar if it is open, else stops a load.
            UiEventData::KeyDown(key) if key.key == Key::Named(NamedKey::Escape) && self.find_on => {
                Some(Action::FindClose)
            }
            UiEventData::KeyDown(key)
                if key.key == Key::Named(NamedKey::Escape) && self.tabs[self.active].loading =>
            {
                Some(Action::Stop)
            }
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
            let loading = self.tabs[self.active].loading;
            let handler = ChromeEvents { ids: self.ids, tabs, loading, actions: &mut actions, url_enter: false, find_enter: false, find_input: false };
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
        // A page that arrived under an open find bar can be searched now that it is laid out.
        if self.find_on && self.tabs[self.active].refind {
            self.find_changed();
        }
        // Scrolling moves nothing in the layout, so it is in time for this frame's paint.
        self.apply_restores();
        // For the page thread: how large to lay a page out. The first page of a window is asked
        // for before the window exists, and waits there for this.
        let area = Some(self.page_viewport(self.active));
        let mut known = self.page_area.lock().unwrap();
        if *known != area {
            *known = area;
            if let Some(reader) = &self.reader {
                let _ = reader.send(Work::Landed);
            }
        }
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
    /// Whether the tab on screen is loading: the reload button then means "stop".
    loading: bool,
    actions: &'a mut Vec<Action>,
    // The handler is called once for each element an event passes; these keep one key press
    // from being acted on once per element.
    url_enter: bool,
    find_enter: bool,
    find_input: bool,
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
                    self.actions.push(if self.loading { Action::Stop } else { Action::Reload });
                } else if chain.contains(&ids.find_prev) {
                    self.actions.push(Action::FindStep(-1));
                } else if chain.contains(&ids.find_next) {
                    self.actions.push(Action::FindStep(1));
                } else if chain.contains(&ids.find_close) {
                    self.actions.push(Action::FindClose);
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
            DomEventData::KeyDown(key)
                if key.key == Key::Named(NamedKey::Enter)
                    && chain.contains(&self.ids.find_text)
                    && !self.find_enter =>
            {
                self.find_enter = true;
                let back = key.modifiers.contains(Modifiers::SHIFT);
                self.actions.push(Action::FindStep(if back { -1 } else { 1 }));
            }
            DomEventData::Input(_) if chain.contains(&self.ids.find_text) && !self.find_input => {
                self.find_input = true;
                self.actions.push(Action::FindChanged);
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
            _ if letter("f") => Some(Action::Find),
            _ if letter("g") => Some(Action::FindStep(if shift { -1 } else { 1 })),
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
        Key::Named(NamedKey::F3) => Some(Action::FindStep(if shift { -1 } else { 1 })),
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
    use blitz_traits::shell::ColorScheme;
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
        // As in a window: the toolbar's first frame does not wait for the first page, and a
        // page with no scripts is not laid out until that frame has said how large pages are.
        frame(browser);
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

    /// A web server for one test: each path answers after `delay` with a status and a body.
    /// Returns the address of its root.
    fn serve(routes: Vec<(&'static str, Duration, u16, String)>) -> Url {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let routes = routes.clone();
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    let request = lines.next().and_then(Result::ok).unwrap_or_default();
                    // The rest of the request, up to the blank line.
                    for line in lines {
                        if line.map_or(true, |line| line.is_empty()) {
                            break;
                        }
                    }
                    let path = request.split(' ').nth(1).unwrap_or("/");
                    let (status, body) = match routes.iter().find(|route| route.0 == path) {
                        Some((_, delay, status, body)) => {
                            std::thread::sleep(*delay);
                            (*status, body.clone())
                        }
                        None => (404, String::new()),
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\ncontent-type: text/html; charset=utf-8\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
        root
    }

    /// What a test's server was asked.
    struct Asked {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body: String,
        bytes: Vec<u8>,
    }

    impl Asked {
        fn header(&self, name: &str) -> &str {
            self.headers.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.as_str())
        }
    }

    /// A web server for one test that sees the whole request and answers with a status, its
    /// own headers and a body. Returns the address of its root.
    fn serve_with(answer: impl Fn(&Asked) -> (u16, Vec<(&'static str, String)>, String) + Send + Sync + 'static) -> Url {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let answer = Arc::new(answer);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let answer = Arc::clone(&answer);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let mut words = line.split_whitespace().map(str::to_string);
                    let mut asked = Asked {
                        method: words.next().unwrap_or_default(),
                        path: words.next().unwrap_or_default(),
                        headers: Vec::new(),
                        body: String::new(),
                        bytes: Vec::new(),
                    };
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':') {
                            asked.headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
                        }
                    }
                    let mut body = vec![0; asked.header("content-length").parse().unwrap_or(0)];
                    let _ = reader.read_exact(&mut body);
                    asked.body = String::from_utf8_lossy(&body).into_owned();
                    asked.bytes = body;
                    let (status, headers, body) = answer(&asked);
                    let mut head = format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
                    if !headers.iter().any(|(name, _)| *name == "content-type") {
                        head.push_str("content-type: text/html; charset=utf-8\r\n");
                    }
                    for (name, value) in headers {
                        head.push_str(&format!("{name}: {value}\r\n"));
                    }
                    let _ = write!(stream, "{head}\r\n{body}");
                });
            }
        });
        root
    }

    #[test]
    fn bytes_a_script_sends_arrive_as_they_are() {
        // What a page compresses before sending starts 1f 8b and is not text: it went out as
        // text all the same, each such byte replaced, and the server could not read it.
        let page = "<!doctype html><body><p id='view'>-</p><p id='buffer'>-</p><p id='xhr'>-</p><script>\
            const say = (id) => (answer) => answer.text().then((text) => { document.getElementById(id).textContent = text; });\
            const bytes = new Uint8Array([0x1f, 0x8b, 0x08, 0x00, 0xff, 0x80, 0x41]);\
            fetch('/bytes', { method: 'POST', headers: { 'Content-Encoding': 'gzip' }, body: bytes.subarray(1, 6) }).then(say('view'));\
            fetch('/bytes', { method: 'POST', body: bytes.buffer }).then(say('buffer'));\
            const xhr = new XMLHttpRequest();\
            xhr.open('POST', '/bytes');\
            xhr.onload = () => { document.getElementById('xhr').textContent = xhr.responseText; };\
            xhr.send(bytes);\
        </script>";
        let root = serve_with(move |asked| match asked.path.as_str() {
            "/" => (200, vec![], page.to_string()),
            _ => (200, vec![], format!("{:02x?} {}", asked.bytes, asked.header("content-type"))),
        });
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "view", "[8b, 08, 00, ff, 80] ");
        wait_for_text(&mut browser, "buffer", "[1f, 8b, 08, 00, ff, 80, 41] ");
        wait_for_text(&mut browser, "xhr", "[1f, 8b, 08, 00, ff, 80, 41] ");
    }

    #[test]
    fn a_script_can_send_and_reads_the_whole_answer() {
        let page = "<!doctype html><body><p id='post'>-</p><p id='xhr'>-</p><p id='gone'>-</p><p id='off'>-</p><script>\
            const say = (id, text) => { document.getElementById(id).textContent = text; };\
            fetch('/echo', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Own': 'mine' }, body: JSON.stringify({ a: 1 }) })\
              .then((answer) => answer.text().then((text) => say('post', [answer.status, answer.ok, answer.headers.get('x-said'), text].join(' '))));\
            const xhr = new XMLHttpRequest();\
            xhr.open('PUT', '/echo');\
            xhr.setRequestHeader('X-Own', 'too');\
            xhr.responseType = 'json';\
            const states = [];\
            xhr.onreadystatechange = () => states.push(xhr.readyState);\
            xhr.addEventListener('load', () => say('xhr', [xhr.status, xhr.getResponseHeader('X-Said'), xhr.response.method, xhr.response.body, states.join('')].join(' ')));\
            xhr.send('plain');\
            const gone = new XMLHttpRequest();\
            gone.open('GET', '/nowhere');\
            gone.onloadend = () => say('gone', gone.status + ' ' + gone.responseText);\
            gone.send();\
            const stop = new AbortController();\
            fetch('/slow', { signal: stop.signal }).catch((error) => say('off', error.name + ' ' + stop.signal.aborted));\
            stop.abort();\
        </script>";
        let root = serve_with(move |asked| match asked.path.as_str() {
            "/" => (200, vec![], page.to_string()),
            "/echo" => (
                201,
                vec![("x-said", asked.header("x-own").to_string()), ("content-type", "application/json".into())],
                format!("{{\"method\":\"{}\",\"type\":\"{}\",\"body\":{:?}}}", asked.method, asked.header("content-type"), asked.body),
            ),
            "/slow" => {
                std::thread::sleep(Duration::from_millis(300));
                (200, vec![], "late".into())
            }
            _ => (404, vec![], "no such thing".into()),
        });
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "post", r#"201 true mine {"method":"POST","type":"application/json","body":"{\"a\":1}"}"#);
        wait_for_text(&mut browser, "xhr", "201 too PUT plain 234");
        wait_for_text(&mut browser, "gone", "404 no such thing");
        wait_for_text(&mut browser, "off", "AbortError true");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn another_origin_is_read_only_as_far_as_it_allows_and_without_the_cookies() {
        // Two servers on one host: two origins, and one cookie jar between them.
        let other = serve_with(|asked| {
            let origin = asked.header("origin").to_string();
            match (asked.method.as_str(), asked.path.as_str()) {
                ("GET", "/open") => (200, vec![("access-control-allow-origin", "*".into())], format!("cookie=[{}]", asked.header("cookie"))),
                ("GET", "/closed") => (200, vec![], "secret".into()),
                ("GET", "/named") => (200, vec![("access-control-allow-origin", origin)], "for you".into()),
                ("OPTIONS", "/guarded") => (
                    204,
                    vec![
                        ("access-control-allow-origin", origin),
                        ("access-control-allow-methods", "PUT".into()),
                        ("access-control-allow-headers", asked.header("access-control-request-headers").to_string()),
                    ],
                    String::new(),
                ),
                ("PUT", "/guarded") => (200, vec![("access-control-allow-origin", origin)], format!("put {}", asked.header("x-own"))),
                // Would answer a DELETE, and nobody is told they may send one.
                ("OPTIONS", "/unasked") => (204, vec![], String::new()),
                ("DELETE", "/unasked") => (200, vec![("access-control-allow-origin", "*".into())], "deleted".into()),
                _ => (404, vec![], String::new()),
            }
        });
        let page = "<!doctype html><body><p id='open'>-</p><p id='closed'>-</p><p id='named'>-</p><p id='guarded'>-</p>\
            <p id='unasked'>-</p><p id='held'>-</p><script>\
            const say = (id, text) => { document.getElementById(id).textContent = text; };\
            const read = (id, path, init) => fetch('OTHER' + path, init).then((answer) => answer.text()).then((text) => say(id, text), () => say(id, 'refused'));\
            read('open', 'open');\
            read('closed', 'closed');\
            read('named', 'named');\
            read('guarded', 'guarded', { method: 'PUT', headers: { 'X-Own': 'asked first' } });\
            read('unasked', 'unasked', { method: 'DELETE' });\
            try { const held = new XMLHttpRequest(); held.open('GET', 'OTHERopen', false); held.send(); say('held', 'read ' + held.responseText); }\
            catch (error) { say('held', 'refused'); }\
        </script>"
            .replace("OTHER", other.as_str());
        let root = serve_with(move |asked| match asked.path.as_str() {
            "/" => (200, vec![("set-cookie", "who=me".into())], page.clone()),
            _ => (404, vec![], String::new()),
        });
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "open", "cookie=[]");
        wait_for_text(&mut browser, "closed", "refused");
        wait_for_text(&mut browser, "named", "for you");
        wait_for_text(&mut browser, "guarded", "put asked first");
        wait_for_text(&mut browser, "unasked", "refused");
        wait_for_text(&mut browser, "held", "refused");
    }

    #[test]
    fn what_a_page_checks_before_it_starts_is_there() {
        // What YouTube's first scripts ask for: when the page began (the old way), somewhere
        // else to parse into, the DOM's interfaces by name, and one `addEventListener` to
        // replace, which the window and every node then use.
        let (mut browser, path) = browser(
            "<!doctype html><body><p id='out'>-</p><p id='heard'>-</p><p id='kinds'>-</p><p id='said'>not yet</p><script>\
               const other = document.implementation.createHTMLDocument('x');\
               other.body.innerHTML = '<b id=\"in\">there</b>';\
               const wheel = new WheelEvent('wheel', { deltaY: 3, clientX: 7, bubbles: true });\
               const heard = [];\
               const kept = EventTarget.prototype.addEventListener;\
               EventTarget.prototype.addEventListener = function (type, listener, options) {\
                 heard.push(type + '@' + (this === window ? 'window' : this.nodeName || 'own'));\
                 return kept.call(this, type, listener, options);\
               };\
               let rang = 0;\
               window.addEventListener('ring', () => rang++);\
               addEventListener('ring', () => rang++);\
               document.body.addEventListener('ring', () => rang++);\
               const own = new EventTarget();\
               own.addEventListener('ring', () => rang++);\
               window.dispatchEvent(new Event('ring'));\
               document.body.dispatchEvent(new Event('ring'));\
               own.dispatchEvent(new Event('ring'));\
               document.getElementById('heard').textContent = heard.join(' ') + ' ' + rang + ' ' +\
                 [window instanceof EventTarget, document.body instanceof EventTarget, own instanceof EventTarget, ({}) instanceof EventTarget].join(' ');\
               document.getElementById('out').textContent = [\
                 performance.timing.responseStart > 0, performance.timing.navigationStart <= Date.now(),\
                 other.getElementById('in').textContent, other.title, document.getElementById('in') === null,\
                 typeof CDATASection.prototype, typeof ProcessingInstruction.prototype, location instanceof Location,\
                 localStorage instanceof Storage, ({}) instanceof Storage, navigator instanceof Navigator,\
                 wheel instanceof MouseEvent, wheel.deltaY, wheel.clientX, wheel.bubbles,\
                 new MessageEvent('message', { data: 'hi' }).data, typeof TouchEvent].join(' ');\
               window.addEventListener('message', (event) => {\
                 document.getElementById('said').textContent = event.data.word + ' ' + (event.source === window) + ' ' + (event.origin === location.origin);\
               });\
               window.postMessage({ word: 'hello' }, '*');\
               document.getElementById('kinds').textContent = [class Named { m() {} }, class {}, function plain(a) { return a; }, Array, Map]\
                 .map((f) => f.toString()).join(' | ');\
             </script>",
        );
        wait_for_text(
            &mut browser,
            "out",
            "true true there x true object object true true false true true 3 7 true hi undefined",
        );
        assert_eq!(text_of(&browser, "heard"), "ring@window ring@window ring@BODY ring@own 4 true true true false");
        wait_for_text(&mut browser, "said", "hello true true");
        // A class says it is one (pages test for the word); a built-in still reads as native.
        assert_eq!(
            text_of(&browser, "kinds"),
            "class Named { [native code] } | class  { [native code] } | function plain(a) { return a; } | \
             function Array() { [native code] } | function Map() { [native code] }"
        );
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_range_takes_a_stretch_of_the_tree() {
        let (mut browser, path) = browser(
            "<!doctype html><body><div id='box'><p id='a'>one two</p><p id='b'>three</p><p id='c'>four five</p></div>\
             <p id='out'>-</p><script>\
               const box = document.getElementById('box');\
               const a = document.getElementById('a').firstChild, c = document.getElementById('c').firstChild;\
               const range = document.createRange();\
               range.setStart(a, 4);\
               range.setEnd(c, 4);\
               const seen = [range.toString(), range.commonAncestorContainer.id, range.collapsed, range instanceof Range,\
                 range.intersectsNode(document.getElementById('b')), range.isPointInRange(a, 2)];\
               const copy = range.cloneContents();\
               seen.push(copy.childNodes.length, copy.textContent, box.textContent);\
               const lifted = range.extractContents();\
               seen.push(lifted.textContent, box.textContent, box.children.length, range.collapsed);\
               const made = document.createRange().createContextualFragment('<i>x</i><b>y</b>');\
               seen.push(made.childNodes.length, made.firstChild.localName);\
               const template = document.createElement('template');\
               template.innerHTML = '<tr><td>cell</td></tr>';\
               seen.push(template.childNodes.length, template.content.firstChild.localName, template.innerHTML);\
               const whole = new Range();\
               whole.selectNodeContents(box);\
               whole.deleteContents();\
               seen.push(box.childNodes.length);\
               document.getElementById('out').textContent = seen.join('|');\
             </script>",
        );
        wait_for_text(
            &mut browser,
            "out",
            "twothreefour|box|false|true|true|false|3|twothreefour|one twothreefour five|twothreefour|one  five|2|true|2|i|0|tr|<tr><td>cell</td></tr>|0",
        );
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_script_a_script_adds_runs() {
        // Text runs inside the call that put it in the page; a `src` runs when it has come,
        // in the order added, and the element hears `load` or `error`. Markup set through
        // `innerHTML` makes script elements that never run.
        let page = "<!doctype html><head></head><body><p id='out'>-</p><p id='inert'>-</p><script>\
            window.log = [];\
            const show = () => { document.getElementById('out').textContent = log.join(' '); };\
            const inline = document.createElement('script');\
            inline.id = 'in';\
            inline.textContent = \"log.push('inline:' + document.currentScript.id)\";\
            document.head.appendChild(inline);\
            log.push('after');\
            const add = (src, id) => {\
              const script = document.createElement('script');\
              script.id = id;\
              script.onload = () => { log.push('load:' + id); show(); };\
              script.onerror = () => { log.push('error:' + id); show(); };\
              script.src = src;\
              document.head.appendChild(script);\
            };\
            const module = document.createElement('script');\
            module.setAttribute('type', 'module');\
            module.textContent = \"log.push('module')\";\
            document.head.appendChild(module);\
            add('/a.js', 'a'); add('/b.js', 'b'); add('/missing.js', 'c');\
            const late = document.createElement('script');\
            document.head.appendChild(late);\
            late.onload = () => { log.push('load:d'); show(); };\
            late.src = '/d.js';\
            document.getElementById('inert').innerHTML = \"<script>log.push('never')<\\/script>x\";\
            document.head.removeChild(inline);\
            document.head.appendChild(inline);\
            log.push('end');\
        </script>";
        let root = serve(vec![
            ("/", NONE, 200, page.into()),
            // The first is the slow one, and still runs first.
            ("/a.js", Duration::from_millis(150), 200, "log.push('a:' + document.currentScript.id)".into()),
            ("/b.js", NONE, 200, "log.push('b')".into()),
            ("/missing.js", NONE, 404, "log.push('never')".into()),
            ("/d.js", NONE, 200, "log.push('d')".into()),
        ]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "inline:in after end module a:a load:a b load:b error:c d load:d");
        assert_eq!(text_of(&browser, "inert"), "log.push('never')x");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn text_comments_and_fragments_are_what_their_interfaces_say() {
        // The last answer is what a shadow DOM polyfill does: it gives a fragment a prototype
        // of its own, made from `DocumentFragment.prototype`, and goes on using it as a node.
        let (mut browser, path) = browser(
            "<!doctype html><body><p id='out'>-</p><script>\
               const fragment = document.createDocumentFragment();\
               fragment.append(document.createElement('i'), 'text');\
               const text = document.createTextNode('x'), comment = document.createComment('c');\
               function Shadow() {}\
               Shadow.prototype = Object.create(DocumentFragment.prototype);\
               const root = document.createDocumentFragment();\
               root.appendChild(document.createElement('b'));\
               Object.setPrototypeOf(root, Shadow.prototype);\
               document.getElementById('out').textContent = [\
                 fragment instanceof DocumentFragment, fragment instanceof Element, fragment instanceof Node,\
                 fragment.children.length, fragment.querySelector('i') !== null, fragment.nodeType,\
                 text instanceof Text, text instanceof CharacterData, comment instanceof Comment, comment instanceof Text,\
                 new Text('made').data, new DocumentFragment().nodeType, new Comment('note').data,\
                 document.createElement('template').content instanceof DocumentFragment,\
                 document.body instanceof DocumentFragment, text.constructor === Text,\
                 root instanceof DocumentFragment && root.children.length + root.firstChild.localName].join(' ');\
             </script>",
        );
        wait_for_text(&mut browser, "out", "true false true 1 true 11 true true true false made 11 note true false true 1b");
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_words_of_a_class_and_the_attributes_by_name() {
        let (mut browser, path) = browser(
            "<!doctype html><body><p id='p' class='a b  a' data-kind='x' title='T'>text</p><link id='l' rel='stylesheet icon'>\
             <p id='out'>-</p><script>\
               const p = document.getElementById('p');\
               const list = p.classList;\
               const seen = [list === p.classList, list instanceof DOMTokenList, list.length, [...list].join('+'), list.contains('b')];\
               list.add('c', 'a');\
               list.remove('b');\
               seen.push(p.className, list.toggle('d'), list.toggle('d'), list.toggle('e', true), list.replace('a', 'z'), list.value, list.item(0), String(list));\
               let refused = 'accepted'; try { list.add('two words'); } catch (error) { refused = error.name; }\
               const words = []; list.forEach((word) => words.push(word)); for (const word of list.values()) words.push(word);\
               p.classList = 'x y';\
               seen.push(refused, words.join(''), p.className, document.getElementById('l').relList.supports('stylesheet'), document.getElementById('l').relList.contains('icon'));\
               const map = p.attributes;\
               seen.push(map instanceof NamedNodeMap, map.length, map.getNamedItem('data-kind').value, String(map.getNamedItem('none')), map.item(0).name,\
                 map.title.value, [...map].map((attribute) => attribute.name).join(','), map.id.ownerElement === p);\
               map.removeNamedItem('title');\
               seen.push(p.hasAttribute('title'));\
               document.getElementById('out').textContent = seen.join(' ');\
             </script>",
        );
        wait_for_text(
            &mut browser,
            "out",
            "true true 2 a+b true a c true false true true z c e z z c e InvalidCharacterError zcezce x y true true \
             true 4 x null id T id,class,data-kind,title true false",
        );
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_custom_element_comes_to_life() {
        // `kept` is what a page's polyfill does: it keeps the DOM's own function from before
        // anything is defined, and calls that. The element must hear of it all the same.
        let page = "<!doctype html><body><x-tag id='early' mood='calm'>was here</x-tag><div id='box'></div>\
            <template id='t'><x-tag id='inert'></x-tag></template>\
            <p id='life'>-</p><p id='made'>-</p><p id='kept'>-</p><script>\
            const log = [];\
            const kept = Node.prototype.appendChild;\
            class Tag extends HTMLElement {\
              static get observedAttributes() { return ['mood']; }\
              constructor() { super(); this.built = true; log.push('new:' + (this.id || '?')); }\
              connectedCallback() { log.push('in:' + this.id); }\
              disconnectedCallback() { log.push('out:' + this.id); }\
              attributeChangedCallback(name, was, now) { log.push(name + ':' + was + '>' + now); }\
              hello() { return 'hello from ' + this.id; }\
            }\
            let later = 'not yet';\
            customElements.whenDefined('x-tag').then((found) => { later = found === Tag; });\
            customElements.define('x-tag', Tag);\
            const early = document.getElementById('early');\
            const box = document.getElementById('box');\
            const made = document.createElement('x-tag');\
            made.id = 'made';\
            box.appendChild(made);\
            made.setAttribute('mood', 'glad');\
            made.setAttribute('other', 'unseen');\
            made.removeAttribute('mood');\
            box.removeChild(made);\
            const direct = new Tag();\
            direct.id = 'direct';\
            kept.call(box, direct);\
            box.innerHTML = '<p><x-tag id=\"parsed\"></x-tag></p>';\
            const loose = document.createElement('div');\
            loose.append(document.createElement('x-tag'));\
            document.getElementById('life').textContent = log.join(' ');\
            document.getElementById('made').textContent = [early.built, early.hello(), early instanceof Tag, early instanceof HTMLElement,\
              made instanceof Tag, direct.localName, document.getElementById('parsed').built, String(document.getElementById('t').content.firstChild.built),\
              customElements.get('x-tag') === Tag, customElements.getName(Tag), customElements instanceof CustomElementRegistry].join(' ');\
            let twice = 'allowed'; try { customElements.define('x-tag', class extends HTMLElement {}); } catch (error) { twice = error.name; }\
            let plain = 'allowed'; try { new HTMLElement(); } catch (error) { plain = 'refused'; }\
            setTimeout(() => { document.getElementById('kept').textContent = [later, twice, plain].join(' '); }, 0);\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "life",
            "new:early mood:null>calm in:early new:? in:made mood:null>glad mood:glad>null out:made new:? in:direct out:direct new:parsed in:parsed new:?",
        );
        wait_for_text(&mut browser, "made", "true hello from early true true true x-tag true undefined true x-tag true");
        wait_for_text(&mut browser, "kept", "true NotSupportedError refused");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn elements_nest_deeper_than_the_engine_allowed_and_a_page_cannot_run_out_the_stack() {
        // Each element adds the next inside its own `connectedCallback`: seven calls a level,
        // so the engine's own limit of 512 stopped this before 110 levels. The second script
        // nests without end, and must be stopped as an error of the page's, not end the
        // process.
        let page = "<!doctype html><body><p id='deep'>-</p><p id='after'>-</p><script>\
            let made = 0;\
            class Deep extends HTMLElement {\
              connectedCallback() { if (++made < 110) this.appendChild(document.createElement('x-deep')); }\
            }\
            customElements.define('x-deep', Deep);\
            document.body.appendChild(document.createElement('x-deep'));\
            document.getElementById('deep').textContent = made + ' ' + document.querySelectorAll('x-deep x-deep').length;\
        </script><script>\
            let down = 0;\
            const fall = () => { down++; [0].forEach(fall); };\
            setTimeout(() => { document.getElementById('after').textContent = 'stopped at ' + (down > 250 ? 'a limit' : down); }, 0);\
            fall();\
        </script>";
        // As much stack as the thread a page's scripts really run on.
        let run = move || {
            let root = serve(vec![("/", NONE, 200, page.into())]);
            let mut browser = browser_at(root);
            wait_for_text(&mut browser, "deep", "110 109");
            wait_for_text(&mut browser, "after", "stopped at a limit");
            assert_eq!(active(&browser).js_errors, 1);
        };
        std::thread::Builder::new().stack_size(PAGE_STACK).spawn(run).unwrap().join().unwrap();
    }

    #[test]
    fn a_custom_element_owns_the_names_html_gives_other_elements() {
        // `data`, `value`, `as`, `src`: properties of particular elements in a browser, and
        // any other element's own to use. They were attributes on every element here, so
        // `this.data = {...}` became the text "[object Object]", an element that set
        // `this.as` when its `as` attribute changed was told of the change it had just made,
        // without end, and a sanitizer that asks whether `data` is the browser's by looking
        // for it on an element of a made-up name was told yes.
        let page = "<!doctype html><body><x-row id='row' as='item'></x-row><input id='field' value='typed'>\
            <p id='own'>-</p><p id='html'>-</p><p id='sound'>-</p><script>\
            let told = 0;\
            class Row extends HTMLElement {\
              static get observedAttributes() { return ['as']; }\
              attributeChangedCallback(name, was, now) { told++; this.as = now; }\
            }\
            customElements.define('x-row', Row);\
            const row = document.getElementById('row');\
            row.data = { items: [1, 2] };\
            row.value = 7; row.src = 'kept as said'; row.type = 'mine'; row.name = 'n'; row.href = 'h';\
            row.title = 'shown'; row.hidden = true; row.tabIndex = 3;\
            document.getElementById('own').textContent = [told, row.as, row.data.items.length, row.value, row.src, row.type, row.href,\
              row.getAttributeNames().sort().join(','), 'value' in HTMLElement.prototype, 'title' in HTMLElement.prototype,\
              row instanceof HTMLElement, row instanceof Element, 'data' in document.createElement('madeupname')].join(' | ');\
            const field = document.getElementById('field');\
            const div = document.createElement('div');\
            div.name = 'box'; div.data = { mine: 1 };\
            const link = document.createElement('a');\
            link.data = { mine: 2 }; link.href = '/there'; link.text = 'go';\
            const own = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');\
            document.getElementById('html').textContent = [field.value, field.type, div.getAttribute('name'), div.src, div.data.mine,\
              link.data.mine, link.getAttributeNames().join(','), link.pathname, link.textContent, typeof own.set, 'src' in link,\
              'loading' in HTMLImageElement.prototype, 'loading' in field, field instanceof HTMLInputElement, field instanceof HTMLElement,\
              div instanceof HTMLInputElement, typeof field.appendChild, typeof field.click,\
              document.createElement('img').complete, document.createElement('script').async].join(' | ');\
            const sound = new Audio('/ping.mp3');\
            sound.load();\
            sound.play().catch((error) => { document.getElementById('sound').textContent = [sound.localName, sound.getAttribute('src'), error.name].join(' '); });\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "own",
            "1 | item | 2 | 7 | kept as said | mine | h | as,hidden,id,tabindex,title | false | true | true | true | false",
        );
        wait_for_text(
            &mut browser,
            "html",
            "typed | text |  |  | 1 | 2 | href | /there | go | function | false | true | false | true | true | false | function | function | true | false",
        );
        wait_for_text(&mut browser, "sound", "audio /ping.mp3 NotSupportedError");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn a_scope_of_many_names_finds_each_one() {
        // The engine's scopes are searched through an index once they hold more than a
        // handful of names (vendor/boa_ast). Everything a scope is asked must come out the
        // same as from a search in order: names declared late, names shadowed by an inner
        // scope, names a closure keeps, a constant that refuses to change, a name used
        // before `let` makes it, and `eval` making and finding names.
        let mut script = String::from("function big() {\n");
        for at in 0..40 {
            script.push_str(&format!("  var v{at} = {at};\n"));
        }
        script.push_str(
            "  let later = v0 + v39 + v17;\n\
               const fixed = 'fixed';\n\
               function inner(v3) { var v5 = 'shadow'; return [v3, v5, v38, fixed, typeof missing].join(','); }\n\
               const keep = () => v20 + v21;\n\
               v20 = 100;\n\
               let refused = 'changed'; try { fixed = 1; } catch (error) { refused = error.name; }\n\
               let early = 'read'; try { tooSoon; } catch (error) { early = error.name; }\n\
               let tooSoon = 1;\n\
               eval('var made = v39 + 1; v1 = 11;');\n\
               { let v2 = 'block'; var seen = v2; }\n\
               return [later, inner('arg'), keep(), refused, early, made, v1, seen, v2].join(' ');\n\
             }\n",
        );
        for at in 0..30 {
            script.push_str(&format!("var top{at} = {at}; let own{at} = top{at} * 2;\n"));
        }
        script.push_str("document.getElementById('out').textContent = big() + ' ' + (top29 + own29 + top0);\n");
        let page = format!("<!doctype html><body><p id='out'>-</p><script>\n{script}</script>");
        let root = serve(vec![("/", NONE, 200, page)]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "56 arg,shadow,38,fixed,undefined 121 TypeError ReferenceError 40 11 block 2 87");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// The engine gave an arrow inside an arrow the global object as `this`, unless the outer
    /// arrow named `this` too. GitHub's router reads a private member that way.
    #[test]
    fn an_arrow_in_an_arrow_has_the_this_of_the_function_around_both() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            class Route { #name = 'private'; plain = 'plain'; get #read() { return this.#name; }\
              two() { return () => () => this.plain; }\
              three() { return () => () => () => this.#read; }\
              mapped(list) { return list.map((each) => (more) => this.#name + each + more); }\
              between() { return () => function () { return () => () => this.plain; }; } }\
            const route = new Route();\
            const literal = { plain: 'literal', make() { return () => () => this.plain; } };\
            function Old() { this.plain = 'old'; }\
            Old.prototype.make = function () { return () => { return () => this.plain; }; };\
            document.getElementById('out').textContent = [route.two()()(), route.three()()()(), route.mapped([1])[0](2),\
              route.between()().call({ plain: 'inner' })()(), literal.make()()(), new Old().make()()(),\
              literal.make().call({ plain: 'no' }).call({ plain: 'no' }), (() => () => this === window)()()].join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "plain private private12 inner literal old literal true");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// An image said neither `load` nor `error`, and its natural size was the size it was
    /// laid out at: YouTube keeps a thumbnail invisible until it has said `load`.
    #[test]
    fn an_image_says_when_its_picture_is_here() {
        let dot = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let page = format!(
            "<!doctype html><body><p id='out'>-</p><img id='parsed' width='40' src='{dot}' onload='said.push(\"parsed \" + this.naturalWidth)'>\
            <img id='bare' width='40'><script>\
            var said = [];\
            const show = () => {{ document.getElementById('out').textContent = said.slice().sort().join(', '); }};\
            const made = document.createElement('img');\
            made.width = 40;\
            made.addEventListener('load', (event) => {{ said.push('made ' + made.naturalWidth + 'x' + made.naturalHeight + ' ' + made.complete + ' ' + event.bubbles); show(); }});\
            made.src = '{dot}';\
            said.push('before ' + made.complete + ' ' + made.naturalWidth);\
            document.body.appendChild(made);\
            const empty = document.createElement('img');\
            empty.onerror = () => {{ said.push('empty error'); show(); }};\
            empty.src = '';\
            document.body.appendChild(empty);\
            const bare = document.getElementById('bare');\
            bare.onerror = bare.onload = () => said.push('bare was told something');\
            said.push('bare ' + bare.complete);\
            document.getElementById('parsed').addEventListener('load', show);\
        </script>"
        );
        let root = serve(vec![("/", NONE, 200, page)]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "bare true, before false 0, empty error, made 1x1 true false, parsed 1");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A custom element inside a `<template>` was made alive when a script moved it about
    /// there, and filled itself in: the template no longer matched what Polymer had read
    /// from it, and stamping it on YouTube's watch page failed. What a template holds
    /// belongs to another document, where nothing is alive until it is imported.
    #[test]
    fn what_a_template_holds_is_not_alive() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            const said = [];\
            let made = 0, told = [];\
            customElements.define('x-item', class extends HTMLElement {\
                static get observedAttributes() { return ['items']; }\
                constructor() { super(); made++; }\
                attributeChangedCallback(name, old, value) { told.push(name + '=' + value); }\
                connectedCallback() { told.push('connected'); this.appendChild(document.createTextNode('filled')); }\
            });\
            const template = document.createElement('template');\
            template.innerHTML = '<p>x</p><template is=\"x-item\" items=\"[[data]]\"><x-item></x-item></template>';\
            const other = template.content.ownerDocument;\
            said.push(other !== document && other instanceof Document && other.defaultView === null);\
            said.push(template.ownerDocument === document && template.content.firstChild.ownerDocument === other);\
            /* What Polymer does with a template inside a template. */\
            const inner = template.content.querySelector('template');\
            const wrap = inner.ownerDocument.createElement('x-item');\
            inner.parentNode.replaceChild(wrap, inner);\
            wrap.appendChild(inner);\
            wrap.setAttribute('items', inner.getAttribute('items'));\
            const moved = inner.content.ownerDocument.createDocumentFragment();\
            moved.appendChild(inner.content);\
            const lifeless = template.content.cloneNode(true);\
            said.push('made ' + made + ' told ' + told.length);\
            const copy = document.importNode(moved, true);\
            said.push('imported ' + made + ' source ' + moved.firstChild.childNodes.length);\
            const loose = document.createElement('div');\
            loose.innerHTML = '<x-item></x-item>';\
            said.push('loose ' + made);\
            document.body.appendChild(loose);\
            document.body.appendChild(lifeless);\
            setTimeout(() => {\
                said.push('joined ' + made + ' ' + told.join(' ') + ' source ' + moved.firstChild.childNodes.length);\
                document.getElementById('out').textContent = said.join(', ');\
            }, 0);\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "true, true, made 0 told 0, imported 1 source 0, loose 1, joined 3 connected items=[[data]] connected source 0",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// The engine's number formatter threw for a number that is not finite, wrote a
    /// percentage as the bare fraction and could not give a number's parts.
    #[test]
    fn numbers_written_for_a_locale() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            const plain = new Intl.NumberFormat('en');\
            const said = [\
                plain.format(NaN), plain.format(-Infinity), plain.format(undefined), plain.format(1234.5),\
                new Intl.NumberFormat('en', { style: 'percent' }).format(0.256),\
                new Intl.NumberFormat('de', { style: 'percent', maximumFractionDigits: 1 }).format(-0.2567),\
                new Intl.NumberFormat('de').formatToParts(-1234.5).map((part) => part.type + ':' + part.value).join(' '),\
                [1, NaN].map(plain.format).join(' '), plain.format === plain.format,\
                NaN.toLocaleString(), (1234.5).toLocaleString('de'), (0.5).toLocaleString('en', { style: 'percent' }),\
                new Intl.PluralRules('en').select(1),\
            ];\
            document.getElementById('out').textContent = said.join(', ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "NaN, -\u{221e}, NaN, 1,234.5, 26%, -25,7\u{a0}%, minusSign:- integer:1 group:. integer:234 decimal:, fraction:5, 1 NaN, true, NaN, 1.234,5, 50%, one",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A canvas had no `getContext`: a script that prepared one (an animation library on
    /// YouTube's watch page) stopped there. The context takes every call and keeps what it
    /// is given; nothing is drawn yet.
    #[test]
    fn a_canvas_gives_a_context_that_takes_every_call() {
        let page = "<!doctype html><body><p id='out'>-</p><canvas id='canvas' width='20' height='10'></canvas><script>\
            const canvas = document.getElementById('canvas');\
            const context = canvas.getContext('2d');\
            context.fillStyle = 'rgba(0,0,0,0)';\
            context.fillRect(0, 0, 1, 1);\
            context.save();\
            context.translate(5, 6);\
            context.scale(2, 2);\
            const moved = context.getTransform();\
            context.lineWidth = 'junk';\
            context.restore();\
            context.createLinearGradient(0, 0, 1, 1).addColorStop(0, 'red');\
            let refused = '';\
            try { new CanvasRenderingContext2D(); } catch (error) { refused = error.name; }\
            const said = [\
                context === canvas.getContext('2d'), canvas.getContext('webgl'), context.canvas === canvas,\
                context.fillStyle, moved.a + ' ' + moved.e + ' ' + moved.f, context.getTransform().isIdentity,\
                context.lineWidth, context.getImageData(0, 0, 2, 2).data.length, canvas.toDataURL().slice(0, 14),\
                canvas.width, context instanceof CanvasRenderingContext2D, refused,\
                'getContext' in document.createElement('div'),\
            ];\
            document.getElementById('out').textContent = said.join(', ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "true, , true, rgba(0,0,0,0), 2 5 6, true, 1, 16, data:image/png, 20, true, TypeError, false",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A flex container that shrinks to fit was as wide as the flex bases of its items: with
    /// `flex: 1 1 0px` around a word, or `overflow: hidden` on it, no wider than nothing, and
    /// the word was not seen (the channel's name on YouTube's watch page). It is as wide as
    /// what the items hold. Every width here is the one Chromium gives.
    #[test]
    fn a_flex_container_that_shrinks_to_fit_is_as_wide_as_what_its_items_hold() {
        let page = "<!doctype html><body style='margin:0; width:800px'><style>\
            .i { display: inline-flex; vertical-align: top }\
            .f { display: flex }\
            b { display: block; width: 50px; height: 10px; flex: none }\
            .g { overflow: hidden; flex: 1 1 0px }\
            </style><p id='out'>-</p>\
            <div class='i' id='two'><div class='g'><b></b></div><div style='flex:1 1 0px'><b style='width:70px'></b></div></div><br>\
            <div class='i' id='basis'><div style='overflow:auto; flex:2 1 10px'><b></b></div><div style='flex:0 0 20px'></div></div><br>\
            <div class='i' id='wrap' style='flex-wrap:wrap'><div class='g'><b></b></div><div class='g'><b></b></div></div><br>\
            <div class='i' id='column' style='flex-direction:column'><div class='g'><b></b></div><div style='flex:1 1 0px'><b></b></div></div><br>\
            <div class='f' style='width:300px'><div id='given' class='g'><b></b></div><div style='flex:1 1 0px'><b style='width:70px'></b></div></div>\
            <div class='f'><div id='item' class='f'><div class='g'><b></b></div></div><div id='rest' style='flex:1'><b></b></div></div>\
            <div class='i' id='capped' style='max-width:60px'><div class='g'><b style='width:100px'></b></div></div><br>\
            <div class='i' id='sized'><div class='g' style='width:40px'><b></b></div></div><br>\
            <div class='i' id='limits'><div class='g' style='min-width:80px'><b></b></div><div class='g' style='max-width:20px'><b></b></div></div><br>\
            <div class='i' id='gaps' style='gap:10px; padding:5px'><div class='g' style='margin:0 3px'><b></b></div><div style='overflow:hidden; flex:3 1 0px'><b></b></div></div><br>\
            <div style='position:relative; height:20px'><div class='f' id='placed' style='position:absolute; left:0; top:0'><div class='g'><b></b></div></div></div>\
            <div class='f' style='flex-direction:column; align-items:flex-start'><div id='start' class='f'><div class='g'><b></b></div><div style='flex:none; width:10px'></div></div></div>\
            <div style='float:left' class='f' id='floated'><div class='g'><b></b></div></div>\
            <script>\
            const wide = (id) => id + ' ' + Math.round(document.getElementById(id).getBoundingClientRect().width);\
            const ids = ['two', 'basis', 'wrap', 'column', 'given', 'item', 'rest', 'capped', 'sized', 'limits', 'gaps', 'placed', 'start', 'floated'];\
            document.getElementById('out').textContent = ids.map(wide).join(', ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "two 120, basis 70, wrap 100, column 50, given 150, item 50, rest 750, capped 60, sized 40, limits 100, gaps 126, placed 50, start 60, floated 50",
        );
    }

    /// An event went from its target up, once: a listener that asked to hear it on the way
    /// down heard it on the way up, after the target, and never heard one that does not
    /// bubble; the window heard events of trees outside the page, and kept neither
    /// `capture` nor `once`; an object with a `handleEvent` heard nothing. What is expected
    /// here is what Chromium writes for the same page.
    #[test]
    fn an_event_goes_down_to_its_target_and_up_again() {
        let page = "<!doctype html><body><p id='out'>-</p><div id='outer'><a id='link' href='#x'><span id='inner'>x</span></a></div><script>\
            const said = [];\
            const outer = document.getElementById('outer'), link = document.getElementById('link'), inner = document.getElementById('inner');\
            const where = (e) => e.currentTarget === window ? 'w' : e.currentTarget === document ? 'd' : e.currentTarget.id;\
            const note = (who) => (e) => said.push(who + ':' + e.eventPhase + where(e));\
            window.addEventListener('click', note('win-down'), true);\
            window.addEventListener('click', note('win-up'), false);\
            document.addEventListener('click', note('doc-down'), { capture: true });\
            document.addEventListener('click', note('doc-up'));\
            outer.addEventListener('click', note('outer-down'), true);\
            outer.addEventListener('click', note('outer-up'));\
            inner.addEventListener('click', note('inner-up'));\
            inner.addEventListener('click', note('inner-down'), true);\
            inner.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));\
            said.push('|');\
            document.addEventListener('focus', note('focus-down'), true);\
            link.addEventListener('focus', note('focus-at'));\
            link.dispatchEvent(new Event('focus'));\
            said.push('|');\
            const stop = (e) => { e.stopPropagation(); said.push('stopped'); };\
            window.addEventListener('click', stop, true);\
            inner.dispatchEvent(new MouseEvent('click', { bubbles: true }));\
            window.removeEventListener('click', stop, true);\
            said.push('|');\
            const object = { handleEvent(e) { said.push('object ' + (this === object) + ' ' + e.type); } };\
            inner.addEventListener('ping', object);\
            window.addEventListener('ping', () => said.push('once'), { once: true });\
            const late = () => said.push('late');\
            outer.addEventListener('ping', () => { document.removeEventListener('ping', late); said.push('removes'); });\
            document.addEventListener('ping', late);\
            document.addEventListener('ping', (e) => said.push(e.composedPath().map((n) => n === window ? 'window' : n.nodeName).join('>')));\
            const ping = new Event('ping', { bubbles: true });\
            inner.dispatchEvent(ping);\
            inner.dispatchEvent(new Event('ping', { bubbles: true }));\
            said.push('after ' + ping.composedPath().length + ' ' + ping.eventPhase + ' ' + ping.currentTarget);\
            const loose = document.createElement('div');\
            const child = loose.appendChild(document.createElement('i'));\
            window.addEventListener('pong', () => said.push('the window heard a tree outside the page'));\
            loose.addEventListener('pong', (e) => said.push('loose ' + e.eventPhase + ' ' + e.composedPath().length), true);\
            child.dispatchEvent(new Event('pong', { bubbles: true }));\
            window.onkeydown = (e) => said.push('window.onkeydown ' + e.eventPhase);\
            inner.dispatchEvent(new Event('keydown', { bubbles: true }));\
            document.getElementById('out').textContent = said.join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "win-down:1w doc-down:1d outer-down:1outer inner-down:2inner inner-up:2inner outer-up:3outer doc-up:3d win-up:3w \
             | focus-down:1d focus-at:2link \
             | win-down:1w stopped \
             | object true ping removes SPAN>A>DIV>BODY>HTML>#document>window once object true ping removes SPAN>A>DIV>BODY>HTML>#document>window \
             after 0 0 null loose 1 2 window.onkeydown 3",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// Asking where a box is runs layout, and rounding after it. Rounding is skipped when
    /// that layout found every answer cached (`vendor/taffy`, `unchanged`): the numbers must
    /// be the same when asked twice, and must follow a change made between two questions.
    #[test]
    fn where_a_box_is_follows_every_change() {
        let page = "<!doctype html><body style='margin:0'><p id='out' style='margin:0;height:20px;overflow:hidden'>-</p>\
            <div id='row' style='display:flex;width:301px'><div id='a' style='flex:1;height:10.4px'></div><div id='b' style='flex:1;height:10.4px'></div></div>\
            <div id='below' style='height:5px'></div><script>\
            const at = (id) => { const r = document.getElementById(id).getBoundingClientRect(); return [r.left, r.top, r.width, r.height].join(','); };\
            const said = [at('b'), at('b'), at('below')];\
            document.getElementById('row').style.width = '400px';\
            said.push(at('b'), at('b'));\
            document.getElementById('a').style.height = '30.6px';\
            said.push(at('below'), at('below'));\
            document.getElementById('out').textContent = said.join(' | ');\
            said.length = 0;\
            said.push(at('below'));\
            document.getElementById('row').remove();\
            said.push(at('below'), at('below'));\
            document.getElementById('out').textContent += ' | ' + said.join(' | ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let browser = browser_at(root);
        let first = text_of(&browser, "out");
        let parts: Vec<&str> = first.split(" | ").collect();
        assert_eq!(parts.len(), 10, "{first}");
        // The same question twice has the same answer.
        assert_eq!(parts[0], parts[1], "{first}");
        assert_eq!(parts[3], parts[4], "{first}");
        assert_eq!(parts[5], parts[6], "{first}");
        assert_eq!(parts[8], parts[9], "{first}");
        // The second box starts half way along the row, and moves when the row widens.
        let number = |part: &str, at: usize| part.split(',').nth(at).unwrap().parse::<f64>().unwrap();
        assert!((number(parts[0], 0) - 150.5).abs() <= 0.5, "{first}");
        assert_eq!(number(parts[3], 0), 200.0, "{first}");
        // What is below moves down when the row grows (10.4 to 30.6 under a top of 20), and
        // up to where the row was when the row is gone.
        assert!((number(parts[2], 1) - 30.4).abs() <= 0.5, "{first}");
        assert!((number(parts[5], 1) - 50.6).abs() <= 0.5, "{first}");
        assert_eq!(number(parts[7], 1), number(parts[5], 1), "{first}");
        assert_eq!(number(parts[8], 1), 20.0, "{first}");
    }

    /// Running out of stack was an error no `try` saw: the whole script ended. A browser
    /// throws a `RangeError`, and pages count on catching it: to learn how deep they may go,
    /// or to fall back to smaller pieces when a call with a very long argument list is
    /// refused. And the handler that catches it must be able to call something.
    #[test]
    fn running_out_of_stack_can_be_caught() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            const said = [];\
            let depth = 0;\
            const deeper = () => { depth++; deeper(); };\
            try { deeper(); said.push('no end'); } catch (error) { said.push(error.name + ' ' + (depth > 50) + ' ' + (error instanceof RangeError)); }\
            function count() { return arguments.length; }\
            const many = new Array(3000000).fill(1);\
            let got;\
            try { got = count.apply(null, many); } catch (error) { got = [error.name, count(1, 2, 3)].join(' then '); }\
            said.push(got);\
            const pieces = [];\
            for (let at = 0; at < many.length; at += 1000) pieces.push(count.apply(null, many.slice(at, at + 1000)));\
            said.push(pieces.length + ' pieces of ' + pieces[0]);\
            document.getElementById('out').textContent = said.join(' | ');\
        </script><script>document.getElementById('out').textContent += ' | and the next script runs';</script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "RangeError true true | RangeError then 3 | 3000 pieces of 1000 | and the next script runs",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A promise rejected with nobody to hear of it was dropped in silence: an `async`
    /// function that threw just stopped, and nothing said why a page went quiet.
    #[test]
    fn a_promise_nobody_handles_is_told_of() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            const said = [];\
            window.addEventListener('unhandledrejection', (event) => {\
                said.push(event.type + ' ' + (event.reason && event.reason.message) + ' ' + (event.promise instanceof Promise));\
                if (event.reason.message === 'kept quiet') event.preventDefault();\
            });\
            (async () => { null.missing; })();\
            Promise.reject(new Error('kept quiet'));\
            Promise.reject(new Error('heard in time')).catch(() => said.push('caught'));\
            const late = Promise.reject(new Error('heard later'));\
            setTimeout(() => {\
                late.catch(() => {});\
                document.getElementById('out').textContent = said.join(', ');\
            }, 20);\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "caught, unhandledrejection cannot convert 'null' or 'undefined' to object true, \
             unhandledrejection kept quiet true, unhandledrejection heard later true",
        );
        // The one a listener took for its own is not an error of the page; the other two are.
        assert_eq!(active(&browser).js_errors, 2);
    }

    /// There was no `DOMParser`, and a document a script was given was a bare object: an
    /// element of it said it belonged to the page. GitHub moves from one page to the next
    /// by reading the next into such a document and importing the part it wants, which it
    /// does only when `ownerDocument` says the part is from elsewhere.
    #[test]
    fn markup_is_read_into_a_document_of_its_own() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            let made = 0;\
            customElements.define('x-frame', class extends HTMLElement { constructor() { super(); made++; } });\
            const text = '<!DOCTYPE html><html lang=\"en\" class=\"a b\"><head><title> Next </title><link rel=\"stylesheet\" href=\"a.css\"></head>' +\
                '<body id=\"top\"><x-frame id=\"frame\"><b>in</b></x-frame><script>window.ran = 1<\\/script></body></html>';\
            const next = new DOMParser().parseFromString(text, 'text/html');\
            const frame = next.querySelector('x-frame#frame');\
            const said = [\
                next instanceof Document && next !== document, next.documentElement.lang, next.documentElement.className, next.title,\
                next.head.children.length, next.body.id, frame.ownerDocument === next, made, window.ran,\
            ];\
            const copy = frame.ownerDocument !== document ? document.importNode(frame, true) : frame;\
            said.push(copy instanceof customElements.get('x-frame'), made, copy.ownerDocument === document, copy.firstChild.textContent);\
            const body = document.adoptNode(next.body);\
            said.push(body.ownerDocument === document, next.body);\
            const empty = document.implementation.createHTMLDocument('blank');\
            empty.body.appendChild(empty.createElement('x-frame'));\
            said.push(empty.title, empty.documentElement.outerHTML, made);\
            const feed = new DOMParser().parseFromString('<feed><entry id=\"1\">a</entry></feed>', 'application/xml');\
            said.push(feed.querySelector('entry').id, new XMLSerializer().serializeToString(feed));\
            document.getElementById('out').textContent = said.join(' | ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "true | en | a b | Next | 2 | top | true | 0 |  | true | 1 | true | in | true |  | \
             blank | <html><head><title>blank</title></head><body><x-frame></x-frame></body></html> | 1 | \
             1 | <feed><entry id=\"1\">a</entry></feed>",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// `performance.mark` and `measure` took what they were given and kept nothing.
    #[test]
    fn marks_and_measures_are_kept() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            const first = performance.mark('first');\
            performance.mark('second', { startTime: first.startTime + 5, detail: { why: 'test' } });\
            const span = performance.measure('span', 'first', 'second');\
            performance.measure('given', { start: 'first', duration: 3 });\
            let refused = '';\
            try { performance.measure('nothing', 'no such mark'); } catch (error) { refused = error.name; }\
            const said = [\
                first instanceof PerformanceMark && first instanceof PerformanceEntry, first.entryType, Math.round(span.duration * 1000) / 1000,\
                performance.getEntriesByName('span')[0] === span, performance.getEntriesByType('mark').length,\
                performance.getEntries().map((entry) => entry.name).join(' '),\
                Math.round(performance.getEntriesByName('given')[0].duration * 1000) / 1000, performance.getEntriesByName('second')[0].detail.why, refused,\
            ];\
            performance.clearMarks('first');\
            performance.clearMeasures();\
            performance.clearResourceTimings();\
            said.push(performance.getEntries().map((entry) => entry.name).join(' '));\
            document.getElementById('out').textContent = said.join(' | ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "true | mark | 5 | true | 2 | first span given second | 3 | test | SyntaxError | second");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A handler written in the markup ran only for `<body onload>`.
    #[test]
    fn a_handler_written_in_the_markup_runs() {
        let page = "<!doctype html><body><p id='out'>-</p>\
            <form id='form'><input id='field' value='typed' onchange='said.push(value + \" \" + form.id + \" \" + event.type)'></form>\
            <a id='link' href='/elsewhere' onclick='said.push(this.id + \" \" + title); return false' title='tip'>go</a>\
            <b id='broken' onclick='this is not script'>x</b><script>\
            var said = [];\
            const link = document.getElementById('link'), field = document.getElementById('field');\
            said.push(link.dispatchEvent(new Event('click', { bubbles: true, cancelable: true })));\
            field.dispatchEvent(new Event('change'));\
            link.setAttribute('onclick', 'said.push(\"again\")');\
            link.click();\
            link.onclick = () => said.push('property');\
            link.click();\
            document.getElementById('broken').click();\
            document.getElementById('out').textContent = said.join(', ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "link tip, false, typed form change, again, property");
        // The one error is the markup that is not script, said once.
        assert_eq!(active(&browser).js_errors, 1);
    }

    /// `document.all` was plain `undefined`. YouTube's sanitizer lets a falsy value through
    /// when it `!== document.all`, so every binding whose value was `undefined` got its
    /// rejected-value marker instead, a string, and what should have been shown stayed hidden.
    #[test]
    fn document_all_is_there_and_says_it_is_not() {
        let page = "<!doctype html><body><p id='out'>-</p><i name='named'></i><script>\
            const all = document.all;\
            document.getElementById('out').textContent = [typeof all, all === undefined, all == undefined, all == null,\
              Boolean(all), all ? 'taken' : 'skipped', undefined !== all, all === document.all, all.length > 3,\
              all.item(0).localName, all.namedItem('out').localName, all.namedItem('named').localName, 'all' in document].join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "undefined false true true false skipped true true true html p i true");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// The stand-in said everything was on screen: YouTube's results page, told its "load
    /// more" marker was, fetched 28 pages of results and held 1.6 GB.
    #[test]
    fn an_observer_reports_what_is_on_screen_and_again_when_that_changes() {
        let page = "<!doctype html><body style='margin:0'><p id='out'>-</p><p id='sizes'>-</p><div id='top' style='height:20px'></div>\
            <div id='spacer' style='height:9000px'></div><div id='more' style='height:10px'></div>\
            <div id='gone' style='display:none'></div><div id='box' style='width:100px;height:10px'></div><script>\
            const said = [], sizes = [];\
            const trusted = 'IntersectionObserverEntry' in window && 'intersectionRatio' in IntersectionObserverEntry.prototype\
              && 'isIntersecting' in IntersectionObserverEntry.prototype && 'contentRect' in ResizeObserverEntry.prototype;\
            const watch = new IntersectionObserver((entries, observer) => {\
              if (!trusted || !(entries[0] instanceof IntersectionObserverEntry)) said.push('not trusted');\
              for (const entry of entries) said.push(entry.target.id + '=' + entry.isIntersecting + '/' + entry.intersectionRatio);\
              document.getElementById('out').textContent = said.join(' ') + (observer === watch ? '' : ' wrong observer');\
            }, { rootMargin: '10px 0px', threshold: [0, 1] });\
            for (const id of ['top', 'more', 'gone']) watch.observe(document.getElementById(id));\
            new ResizeObserver((entries) => {\
              for (const entry of entries) sizes.push(entry.contentRect.width + 'x' + entry.contentBoxSize[0].blockSize);\
              document.getElementById('sizes').textContent = sizes.join(' ');\
            }).observe(document.getElementById('box'));\
            setTimeout(() => { document.getElementById('spacer').remove(); document.getElementById('box').style.width = '50px'; }, 30);\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        // First what is so, each element once; then only what the change made different.
        wait_for_text(&mut browser, "out", "top=true/1 more=false/0 gone=false/0 more=true/1");
        wait_for_text(&mut browser, "sizes", "100x10 50x10");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// Blitz wrote an element with no children as `<p />`, which HTML reads back as a `<p>`
    /// left open.
    #[test]
    fn markup_read_from_an_element_reads_back_as_the_same_tree() {
        let page = "<!doctype html><body><p id='out'>-</p><div id='from'><p></p><br><img alt='a&quot;b'><x-y></x-y>\
            <span>t &amp; &lt;u&gt;&nbsp;</span><!-- note --><input disabled><svg viewBox='0 0 1 1'><path d='M0 0'/></svg>\
            <template><i></i><template><b>n</b></template></template><script type='text/plain'>1 < 2 && 3</script></div>\
            <script>\
            const from = document.getElementById('from'), to = document.createElement('div');\
            to.innerHTML = from.innerHTML;\
            const shape = (node) => [...node.childNodes].map((child) => child.nodeName).join();\
            document.getElementById('out').textContent = [to.innerHTML === from.innerHTML, shape(to) === shape(from), to.childNodes.length,\
              document.createElement('div').outerHTML, document.createElement('br').outerHTML, from.firstChild.outerHTML,\
              to.querySelector('template').innerHTML, to.querySelector('span').outerHTML, to.querySelector('img').outerHTML,\
              to.querySelector('script').outerHTML].join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "true true 10 <div></div> <br> <p></p> <i></i><template><b>n</b></template> \
             <span>t &amp; &lt;u&gt;&nbsp;</span> <img alt=\"a&quot;b\"> <script type=\"text/plain\">1 < 2 && 3</script>",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A shadow tree exists for scripts and is not drawn: the element keeps showing its own
    /// children.
    #[test]
    fn a_shadow_tree_is_there_for_scripts() {
        let page = "<!doctype html><body><p id='out'>-</p><x-card id='card'><b slot='title'>Title</b>body text</x-card>\
            <div id='plain'></div><script>\
            const said = []; let wrapped = 0;\
            const before = Element.prototype.attachShadow;\
            Element.prototype.attachShadow = function (init) { wrapped++; return before.call(this, init); };\
            customElements.define('x-card', class extends HTMLElement {\
              constructor() { super(); this.root = this.attachShadow({ mode: 'open' });\
                this.root.innerHTML = '<h2 id=\"head\"><slot name=\"title\"></slot></h2><slot>empty</slot><slot name=\"none\"><i>fallback</i></slot>'; } });\
            const card = document.getElementById('card'), root = card.shadowRoot;\
            const [title, rest, none] = root.querySelectorAll('slot');\
            said.push(root === card.root, root instanceof ShadowRoot, root instanceof DocumentFragment, root.host === card, root.mode);\
            said.push(root.getElementById('head').localName, root.firstChild.getRootNode() === root, document.getElementById('head'));\
            said.push(title.assignedElements().map((e) => e.textContent).join(), rest.assignedNodes().map((n) => n.textContent).join());\
            said.push(none.assignedNodes().length, none.assignedNodes({ flatten: true })[0].textContent, card.firstChild.assignedSlot === title);\
            let twice = 'allowed'; try { card.attachShadow({ mode: 'open' }); } catch (error) { twice = error.name; }\
            let img = 'allowed'; try { document.createElement('img').attachShadow({ mode: 'open' }); } catch (error) { img = error.name; }\
            const closed = document.getElementById('plain').attachShadow({ mode: 'closed' });\
            said.push(twice, img, closed.mode, document.getElementById('plain').shadowRoot, 'attachShadow' in document.createElement('i'));\
            const sheet = new CSSStyleSheet();\
            sheet.replaceSync('#out { margin-left: 21px } /* } */ @media (min-width: 1px) { b { top: 0 } } @import \"x.css\";');\
            sheet.insertRule('#out { margin-top: 5px }', 1);\
            root.adoptedStyleSheets = [sheet];\
            said.push(sheet instanceof CSSStyleSheet, sheet.cssRules.length, sheet.cssRules[1].selectorText, root.adoptedStyleSheets.length);\
            said.push(getComputedStyle(document.getElementById('out')).marginLeft);\
            document.adoptedStyleSheets.push(sheet);\
            said.push(getComputedStyle(document.getElementById('out')).marginLeft);\
            sheet.deleteRule(0);\
            said.push(getComputedStyle(document.getElementById('out')).marginLeft, getComputedStyle(document.getElementById('out')).marginTop);\
            document.adoptedStyleSheets = [];\
            said.push(getComputedStyle(document.getElementById('out')).marginTop, document.querySelectorAll('style').length);\
            const inner = card.attachInternals();\
            inner.states.add('open');\
            said.push(inner.shadowRoot === root, inner.states.has('open'), inner instanceof ElementInternals, wrapped);\
            document.getElementById('out').textContent = said.join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(
            &mut browser,
            "out",
            "true true true true open h2 true  Title body text 0 fallback true NotSupportedError NotSupportedError \
             closed  true true 4 #out 1 0px 21px 0px 5px 16px 0 true true true 4",
        );
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn random_values_and_identifiers() {
        let page = "<!doctype html><body><p id='out'>-</p><script>\
            const eight = crypto.getRandomValues(new Uint8Array(64));\
            const again = crypto.getRandomValues(new Uint8Array(64));\
            const wide = new Uint32Array(4);\
            const same = crypto.getRandomValues(wide) === wide;\
            const part = new Uint8Array(8);\
            crypto.getRandomValues(part.subarray(2, 4));\
            const id = crypto.randomUUID();\
            let refused = 'taken'; try { crypto.getRandomValues(new Float32Array(2)); } catch (error) { refused = error.name; }\
            let tooMany = 'taken'; try { crypto.getRandomValues(new Uint8Array(65537)); } catch (error) { tooMany = error.name; }\
            document.getElementById('out').textContent = [new Set(eight).size > 20, eight.join() !== again.join(), same,\
              wide.some((n) => n > 65535), part[0] + part[1] + part[4] + part[5] + part[6] + part[7],\
              /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id), id !== crypto.randomUUID(),\
              refused, tooMany, crypto instanceof Crypto, typeof crypto.subtle].join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "true true true true 0 true true TypeMismatchError QuotaExceededError true undefined");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn a_mutation_observer_is_told_what_changed() {
        let page = "<!doctype html><body><div id='box' class='a'><span id='word'>one</span></div><div id='other'></div>\
            <p id='sync'>-</p><p id='seen'>-</p><p id='after'>-</p><script>\
            const box = document.getElementById('box');\
            const word = document.getElementById('word');\
            const seen = [];\
            const observer = new MutationObserver((records, self) => {\
              for (const r of records) seen.push(r.type === 'childList' ? '+' + r.addedNodes.length + '-' + r.removedNodes.length + '@' + r.target.id\
                : r.type === 'attributes' ? r.attributeName + '=' + r.oldValue + '@' + r.target.id : 'text=' + r.oldValue);\
              document.getElementById('seen').textContent = seen.join(' ') + ' ' + (self === observer);\
            });\
            observer.observe(box, { childList: true, subtree: true, attributeFilter: ['class', 'title'], attributeOldValue: true, characterData: true, characterDataOldValue: true });\
            box.appendChild(document.createElement('i'));\
            word.firstChild.data = 'two';\
            word.firstChild.nodeValue = 'two';\
            word.textContent = 'three';\
            box.className = 'b';\
            box.title = 'T';\
            box.id = 'box';\
            box.lang = 'en';\
            word.remove();\
            document.getElementById('other').appendChild(document.createElement('b'));\
            document.getElementById('sync').textContent = 'told ' + seen.length + ' so far';\
            setTimeout(() => {\
              const quiet = new MutationObserver(() => { seen.push('never'); });\
              quiet.observe(box, { childList: true });\
              box.appendChild(document.createElement('u'));\
              const taken = quiet.takeRecords().length;\
              quiet.disconnect();\
              box.appendChild(document.createElement('u'));\
              observer.disconnect();\
              box.appendChild(document.createElement('u'));\
              setTimeout(() => { document.getElementById('after').textContent = taken + ' ' + seen.includes('never') + ' ' + seen.length; }, 0);\
            }, 0);\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "sync", "told 0 so far");
        wait_for_text(&mut browser, "seen", "+1-0@box text=one text=two +1-1@word class=a@box title=null@box +0-1@box true");
        wait_for_text(&mut browser, "after", "1 false 7");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn an_element_gives_its_attributes_as_properties() {
        let page = "<!doctype html><body><p id='out'>-</p><p id='kinds'>-</p>\
            <a id='a' href='/x' target='_blank' title='T'>a</a><img id='i' src='p.png' alt='A'>\
            <input id='n' name='nm' required maxlength='7'><ul id='u'><li id='one'>1</li><li id='two'><b id='deep'>2</b></li></ul>\
            <script id='s' src='/s.js' defer></script><script>\
            const g = (id) => document.getElementById(id);\
            g('a').rel = 'noopener'; g('n').required = false; g('i').tabIndex = 3;\
            g('out').textContent = [g('a').target, g('a').title, g('a').getAttribute('rel'), g('i').src === new URL('p.png', location.href).href,\
              g('i').alt, g('n').name, g('n').hasAttribute('required'), g('n').maxLength, g('s').src.endsWith('/s.js'), g('s').defer, g('s').async,\
              g('u').tabIndex, g('a').tabIndex, g('i').getAttribute('tabindex'), g('u').title === '', g('i').crossOrigin === null].join(' ');\
            const before = g('one').compareDocumentPosition(g('deep'));\
            g('kinds').textContent = [g('i') instanceof HTMLImageElement, g('a') instanceof HTMLImageElement, g('a') instanceof HTMLAnchorElement,\
              g('u') instanceof HTMLElement, (before & Node.DOCUMENT_POSITION_FOLLOWING) !== 0, g('deep').compareDocumentPosition(g('u')) & 8,\
              g('u').compareDocumentPosition(g('deep')) & 16, g('deep').getRootNode() === document, document.importNode(g('u'), true).children.length].join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into()), ("/s.js", NONE, 200, "1".into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "_blank T noopener true A nm false 7 true true false -1 0 3 true true");
        wait_for_text(&mut browser, "kinds", "true false true true true 8 16 true 2");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn a_script_can_make_its_own_event_targets_and_walk_the_tree() {
        let page = "<!doctype html><body><div id='tree'>one<b>two<!-- not this --></b><i hidden>three</i>four</div>\
            <p id='walk'>-</p><p id='heard'>-</p><script>\
            const walker = document.createTreeWalker(document.getElementById('tree'), NodeFilter.SHOW_TEXT, {\
              acceptNode: (node) => (node.parentNode.hidden ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT) });\
            const seen = [];\
            while (walker.nextNode()) seen.push(walker.currentNode.data);\
            const back = walker.previousNode().data;\
            const elements = document.createNodeIterator(document.getElementById('tree'), NodeFilter.SHOW_ELEMENT);\
            const names = [];\
            for (let node; (node = elements.nextNode());) names.push(node.localName);\
            document.getElementById('walk').textContent = seen.join(',') + ' ' + back + ' ' + names.join(',') + ' ' + (walker instanceof TreeWalker);\
            class Bus extends EventTarget { constructor() { super(); this.count = 0; } }\
            const bus = new Bus();\
            const stop = new AbortController();\
            bus.addEventListener('ping', (event) => { bus.count += event.detail; }, { signal: stop.signal });\
            bus.addEventListener('ping', () => { bus.count += 100; }, { once: true });\
            bus.dispatchEvent(new CustomEvent('ping', { detail: 1 }));\
            bus.dispatchEvent(new CustomEvent('ping', { detail: 1 }));\
            stop.abort();\
            bus.dispatchEvent(new CustomEvent('ping', { detail: 1 }));\
            document.getElementById('heard').textContent = [bus.count, bus instanceof EventTarget, document.body instanceof EventTarget,\
              window instanceof EventTarget, ({}) instanceof EventTarget, new Image(3, 4).getAttribute('width')].join(' ');\
        </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "walk", "one,two,four two div,b,i true");
        wait_for_text(&mut browser, "heard", "102 true true true false 3");
        assert_eq!(active(&browser).js_errors, 0);
    }

    /// A browser with no window on a page from the network.
    fn browser_at(url: Url) -> Browser {
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), url);
        browser.chrome.set_viewport(Viewport::new(1000, 700, 1.0, ColorScheme::Light));
        settle(&mut browser);
        browser
    }

    /// Keep the browser running until the element with this id says `want`.
    fn wait_for_text(browser: &mut Browser, id: &str, want: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while text_of(browser, id) != want {
            assert!(Instant::now() < deadline, "#{id} is {:?}, never {want:?}", text_of(browser, id));
            std::thread::sleep(Duration::from_millis(2));
            browser.poll(None);
        }
    }

    const NONE: Duration = Duration::ZERO;

    /// Run the browser's queue until the tab at `index` has its page, without the frame that
    /// would lay it out.
    fn arrive(browser: &mut Browser, index: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while browser.tabs[index].loading {
            assert!(Instant::now() < deadline, "the page never arrived");
            std::thread::sleep(Duration::from_millis(2));
            browser.poll(None);
        }
    }

    fn size_of(browser: &Browser, id: &str) -> (f32, f32) {
        let host = browser.chrome.get_node(active(browser).host).unwrap();
        let page = host.subdoc().expect("a page is shown").inner();
        let size = page.get_node(page.get_element_by_id(id).unwrap()).unwrap().final_layout().size;
        (size.width, size.height)
    }

    #[test]
    fn a_page_without_scripts_arrives_laid_out_with_its_stylesheet() {
        if !load_thread() {
            return;
        }
        let page = "<!doctype html><title>Styled</title><link rel='stylesheet' href='/tall.css'>\
                    <body style='margin: 0'><p id='p'>text</p>";
        let root = serve(vec![
            ("/", NONE, 200, page.into()),
            ("/tall.css", Duration::from_millis(40), 200, "#p { height: 321px; width: 50%; margin: 0 }".into()),
        ]);
        let mut browser = browser_at(Url::parse(BLANK).unwrap());
        browser.load(0, root, Kind::Push);
        arrive(&mut browser, 0);
        // No frame has run since the page was asked for: this layout is the page thread's, at
        // the width the window's last frame gave pages.
        assert_eq!(size_of(&browser, "p"), (500.0, 321.0));
        assert_eq!(active(&browser).title, "Styled");
        frame(&mut browser);
        assert_eq!(size_of(&browser, "p"), (500.0, 321.0));
    }

    #[test]
    fn a_page_asked_for_before_there_was_a_window_can_still_ask_to_be_repainted() {
        struct Counting(std::sync::atomic::AtomicUsize);
        impl blitz_traits::shell::ShellProvider for Counting {
            fn request_redraw(&self) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let tall = "<!doctype html><title>Tall</title><body><div style='height: 5000px'>tall</div>";
        let root = serve(vec![("/", Duration::from_millis(30), 200, tall.into())]);
        // As the window does it: the browser is made, and asks for its first page, and only
        // then is there a window to give it a shell and a size.
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), root);
        let shell = Arc::new(Counting(Default::default()));
        browser.chrome.set_shell_provider(shell.clone());
        browser.chrome.set_viewport(Viewport::new(1000, 700, 1.0, ColorScheme::Light));
        settle(&mut browser);
        assert_eq!(active(&browser).title, "Tall");

        send(&mut browser, UiEventData::PointerMove(pointer(500.0, 400.0, false)));
        let before = shell.0.load(std::sync::atomic::Ordering::Relaxed);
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
        assert!(shell.0.load(std::sync::atomic::Ordering::Relaxed) > before, "the scrolled page asked for a repaint");
    }

    #[test]
    fn an_import_map_says_where_a_bare_module_name_comes_from() {
        let page = "<!doctype html><body><p id='out'>-</p>\
            <script type='importmap'>{\"imports\": {\"words\": \"/lib/words-1f3a.js\", \"kit/\": \"/lib/kit/\"}}</script>\
            <script type='module'>\
              import { word } from 'words';\
              import { more } from 'kit/more.js';\
              document.getElementById('out').textContent = word + ' ' + more + ' ' + (navigator.userAgent === '%UA%');\
            </script>";
        // What scripts are told and what servers are told must be the same string.
        let page = page.replace("%UA%", blitz_net::USER_AGENT);
        let root = serve(vec![
            ("/", NONE, 200, page),
            ("/lib/words-1f3a.js", NONE, 200, "export const word = import.meta.url.endsWith('/lib/words-1f3a.js') ? 'mapped' : import.meta.url;".into()),
            ("/lib/kit/more.js", NONE, 200, "export const more = 'under a prefix';".into()),
        ]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "out", "mapped under a prefix true");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn a_page_waiting_for_its_stylesheet_does_not_hold_the_next_one() {
        if !load_thread() {
            return;
        }
        let slow = "<!doctype html><title>Slow</title><link rel='stylesheet' href='/slow.css'><p id='p'>slow</p>";
        let root = serve(vec![
            ("/slow", NONE, 200, slow.into()),
            ("/slow.css", Duration::from_millis(600), 200, "#p { height: 50px }".into()),
            ("/quick", NONE, 200, "<!doctype html><title>Quick</title><p id='p'>quick</p>".into()),
        ]);
        let mut browser = browser_at(Url::parse(BLANK).unwrap());
        browser.load(0, root.join("slow").unwrap(), Kind::Push);
        // Long enough for the slow page to be read and to be waiting.
        std::thread::sleep(Duration::from_millis(100));
        browser.poll(None);
        assert!(browser.tabs[0].loading, "the page waits for its stylesheet");

        browser.open_tab(root.join("quick").unwrap());
        arrive(&mut browser, 1);
        assert_eq!(browser.tabs[1].title, "Quick");
        assert!(browser.tabs[0].loading, "and the page asked for after it did not wait with it");

        arrive(&mut browser, 0);
        assert_eq!(browser.tabs[0].title, "Slow");
    }

    #[test]
    fn a_fetch_does_not_hold_the_page_while_the_server_thinks() {
        let page = "<!doctype html><body><p id='out'>before</p><p id='next'></p><script>\
            const out = document.getElementById('out');\
            fetch('/slow').then((answer) => answer.json()).then((data) => { out.textContent = data.word; });\
            out.textContent = 'asked';\
            setTimeout(() => { document.getElementById('next').textContent = 'timer ran'; }, 20);\
            </script>";
        let slow = Duration::from_millis(400);
        let root = serve(vec![("/", NONE, 200, page.into()), ("/slow", slow, 200, r#"{"word":"answered"}"#.into())]);
        let began = Instant::now();
        let mut browser = browser_at(root);
        // The page is on screen and its timers run long before the server answers.
        assert_eq!(text_of(&browser, "out"), "asked");
        wait_for_text(&mut browser, "next", "timer ran");
        assert!(began.elapsed() < slow, "the page waited for its fetch: {:?}", began.elapsed());
        assert_eq!(text_of(&browser, "out"), "asked");
        wait_for_text(&mut browser, "out", "answered");
        assert_eq!(active(&browser).js_errors, 0);
    }

    #[test]
    fn a_fetch_the_server_refuses_resolves_and_one_that_reaches_nobody_rejects() {
        let page = "<!doctype html><body><p id='refused'></p><p id='nobody'></p><script>\
            fetch('/missing').then(\
              (answer) => { document.getElementById('refused').textContent = answer.status + ' ' + answer.ok; },\
              (error) => { document.getElementById('refused').textContent = 'rejected'; });\
            fetch('http://127.0.0.1:9/').then(\
              () => { document.getElementById('nobody').textContent = 'resolved'; },\
              (error) => { document.getElementById('nobody').textContent = error.name; });\
            </script>";
        let root = serve(vec![("/", NONE, 200, page.into())]);
        let mut browser = browser_at(root);
        wait_for_text(&mut browser, "refused", "404 false");
        wait_for_text(&mut browser, "nobody", "TypeError");
    }

    #[test]
    fn a_fetch_answered_while_its_tab_is_hidden_settles_when_the_tab_returns() {
        let page = "<!doctype html><body><p id='out'>asked</p><script>\
            fetch('/data').then((answer) => answer.text()).then((text) => {\
              document.getElementById('out').textContent = text; });\
            </script>";
        let root = serve(vec![("/", NONE, 200, page.into()), ("/data", Duration::from_millis(60), 200, "here".into())]);
        let mut browser = browser_at(root);
        key(&mut browser, Key::Character("t".into()), Modifiers::CONTROL);
        std::thread::sleep(Duration::from_millis(250));
        for _ in 0..5 {
            browser.poll(None);
        }
        key(&mut browser, Key::Named(NamedKey::Tab), Modifiers::CONTROL);
        wait_for_text(&mut browser, "out", "here");
    }

    #[test]
    fn scripts_run_in_the_order_their_attributes_ask_for() {
        let dir = std::env::temp_dir().join(format!("wisp-test-{}-order", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["deferred", "whenever", "plain"] {
            std::fs::write(dir.join(format!("{name}.js")), format!("log('{name}');")).unwrap();
        }
        std::fs::write(
            dir.join("page.html"),
            "<!doctype html><body><p id='out'></p>\
             <script>const ran = []; const log = (what) => { ran.push(what); };</script>\
             <script defer src='deferred.js'></script>\
             <script async src='whenever.js'></script>\
             <script type='module'>log('module');</script>\
             <script nomodule>log('fallback for old browsers');</script>\
             <script id='me'>log('inline ' + document.currentScript.id);</script>\
             <script src='plain.js'></script>\
             <script>document.addEventListener('DOMContentLoaded', () => {\
               document.getElementById('out').textContent = ran.join(', ') + '; ' + document.currentScript; });</script>",
        )
        .unwrap();
        let mut browser = Browser::new(Net::new(Arc::new(NoWake)), Url::from_file_path(dir.join("page.html")).unwrap());
        settle(&mut browser);
        assert_eq!(text_of(&browser, "out"), "inline me, plain, deferred, module, whenever; null");
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_script_makes_and_dispatches_its_own_events() {
        let (browser, path) = browser(
            "<!doctype html><body><div id='outer'><span id='inner'></span></div><p id='out'></p><script>\
               const seen = [];\
               const outer = document.getElementById('outer'), inner = document.getElementById('inner');\
               outer.addEventListener('saved', (event) => {\
                 seen.push('outer got ' + event.detail.id + ' from ' + event.target.id);\
                 seen.push(String(event instanceof CustomEvent && event instanceof Event && !event.isTrusted));\
               });\
               inner.dispatchEvent(new CustomEvent('saved', { bubbles: true, detail: { id: 7 } }));\
               inner.dispatchEvent(new CustomEvent('saved', { detail: { id: 8 } }));\
               outer.addEventListener('ask', (event) => event.preventDefault());\
               seen.push('allowed ' + outer.dispatchEvent(new Event('ask', { cancelable: true })));\
               window.addEventListener('ping', (event) => seen.push('window ' + event.type));\
               window.dispatchEvent(new Event('ping'));\
               document.addEventListener('click', (event) => seen.push('click is an Event: ' + (event instanceof Event)));\
               inner.dispatchEvent(new MouseEvent('click', { bubbles: true, clientX: 5 }));\
               document.getElementById('out').textContent = seen.join('; ');\
             </script>",
        );
        assert_eq!(
            text_of(&browser, "out"),
            "outer got 7 from inner; true; allowed false; window ping; click is an Event: true"
        );
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cookies_and_storage_last_as_long_as_the_page() {
        let (browser, path) = browser(
            "<!doctype html><body><p id='out'></p><script>\
               const seen = [document.cookie === '' ? 'no cookies' : document.cookie];\
               document.cookie = 'theme=dark; path=/; max-age=3600';\
               document.cookie = 'seen=1';\
               document.cookie = 'seen=2; SameSite=Lax';\
               document.cookie = 'gone=1; max-age=0';\
               seen.push(document.cookie);\
               localStorage.setItem('a', 1);\
               localStorage.b = 'two';\
               seen.push(localStorage.getItem('a') + localStorage.b + localStorage.length + localStorage.getItem('none'));\
               sessionStorage.setItem('a', 'other');\
               localStorage.removeItem('a');\
               seen.push(String(localStorage.getItem('a')) + sessionStorage.getItem('a'));\
               document.getElementById('out').textContent = seen.join('; ');\
             </script>",
        );
        assert_eq!(text_of(&browser, "out"), "no cookies; theme=dark; seen=2; 1two2null; nullother");
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }

    fn type_text(browser: &mut Browser, text: &str) {
        for c in text.chars() {
            let event = BlitzKeyEvent {
                key: Key::Character(c.to_string()),
                code: Code::Unidentified,
                modifiers: Modifiers::empty(),
                location: Location::Standard,
                is_auto_repeating: false,
                is_composing: false,
                state: KeyState::Pressed,
                text: Some(c.to_string().into()),
            };
            send(browser, UiEventData::KeyDown(event));
        }
    }

    fn chrome_text(browser: &Browser, node: NodeId) -> String {
        browser.chrome.get_node(node).unwrap().text_content()
    }

    fn selected(browser: &Browser) -> Option<String> {
        let host = browser.chrome.get_node(active(browser).host).unwrap();
        host.subdoc().unwrap().inner().get_selected_text()
    }

    #[test]
    fn find_in_page_counts_selects_and_scrolls_to_each_match() {
        let (mut browser, path) = browser(
            "<!doctype html><body style='margin:0'><p>A Needle at the top.</p>\
             <div style='height:3000px'></div><p>Lower: needle and <b>NEEDLE</b> again.</p>\
             <p style='display:none'>a needle nobody can see</p><div style='height:3000px'></div>",
        );
        key(&mut browser, Key::Character("f".into()), Modifiers::CONTROL);
        assert!(browser.typing(), "the find bar takes the keys");
        type_text(&mut browser, "needle");
        assert_eq!(chrome_text(&browser, browser.ids.find_count), "1 of 3");
        assert_eq!(selected(&browser).as_deref(), Some("Needle"));
        assert_eq!(page_scroll(&browser), 0.0);

        key(&mut browser, Key::Named(NamedKey::Enter), Modifiers::empty());
        assert_eq!(chrome_text(&browser, browser.ids.find_count), "2 of 3");
        assert_eq!(selected(&browser).as_deref(), Some("needle"));
        let view = {
            let host = browser.chrome.get_node(active(&browser).host).unwrap();
            host.final_layout().size.height as f64
        };
        let scroll = page_scroll(&browser);
        assert!(scroll > 2000.0 && scroll < 3100.0, "the match is brought into view: {scroll} (view {view})");

        key(&mut browser, Key::Named(NamedKey::Enter), Modifiers::empty());
        assert_eq!(selected(&browser).as_deref(), Some("NEEDLE"));
        key(&mut browser, Key::Named(NamedKey::Enter), Modifiers::empty());
        assert_eq!(chrome_text(&browser, browser.ids.find_count), "1 of 3", "and round again");
        key(&mut browser, Key::Named(NamedKey::Enter), Modifiers::SHIFT);
        assert_eq!(chrome_text(&browser, browser.ids.find_count), "3 of 3");

        type_text(&mut browser, "x");
        assert_eq!(chrome_text(&browser, browser.ids.find_count), "No matches");
        assert_eq!(selected(&browser), None);

        key(&mut browser, Key::Named(NamedKey::Escape), Modifiers::empty());
        assert!(!browser.find_on && !browser.typing());
        assert_eq!(chrome_text(&browser, browser.ids.find_count), "");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_load_says_it_is_loading_and_can_be_stopped() {
        let root = serve(vec![
            ("/", NONE, 200, "<!doctype html><title>First</title><p id='here'>first page</p>".into()),
            ("/slow", Duration::from_secs(3), 200, "<!doctype html><title>Second</title>".into()),
        ]);
        let mut browser = browser_at(root.clone());
        assert_eq!(chrome_text(&browser, active(&browser).label), "First");
        assert_eq!(chrome_text(&browser, browser.ids.reload_mark), "\u{21bb}");

        browser.load(0, root.join("slow").unwrap(), Kind::Push);
        assert!(active(&browser).loading);
        assert_eq!(chrome_text(&browser, active(&browser).label), "Loading\u{2026}");
        assert_eq!(chrome_text(&browser, browser.ids.reload_mark), "\u{d7}", "reload offers to stop");
        assert_eq!(text_of(&browser, "here"), "first page", "the old page stays until the new one comes");

        key(&mut browser, Key::Named(NamedKey::Escape), Modifiers::empty());
        assert!(!active(&browser).loading);
        assert_eq!(chrome_text(&browser, active(&browser).label), "First");
        assert_eq!(active(&browser).address, root.as_str());
        // The answer that eventually comes is for a load nobody is waiting on.
        std::thread::sleep(Duration::from_millis(50));
        browser.poll(None);
        assert_eq!(active(&browser).title, "First");
    }

    #[test]
    fn the_small_apis_scripts_reach_for_first_are_there() {
        let (mut browser, path) = browser(
            "<!doctype html><body><ul id='list'><li id='b'>b</li></ul><p id='out'></p><p id='seen'></p><script>\
               const b = document.getElementById('b');\
               b.insertAdjacentHTML('beforebegin', '<li>a</li>');\
               b.insertAdjacentHTML('afterend', '<li>c</li><li>d</li>');\
               document.getElementById('list').insertAdjacentHTML('beforeend', '<li>e</li>');\
               const t0 = performance.now();\
               const seen = [\
                 document.getElementById('list').textContent,\
                 matchMedia('(min-width: 600px) and (prefers-color-scheme: light)').matches,\
                 matchMedia('(max-width: 600px), print').matches,\
                 b.toggleAttribute('hidden') && b.hasAttribute('hidden'),\
                 document.URL === location.href, typeof t0 === 'number' && t0 >= 0,\
                 navigator.language, customElements.get('x-none') === undefined];\
               document.getElementById('out').textContent = seen.join(' ');\
               new IntersectionObserver((entries) => {\
                 document.getElementById('seen').textContent = entries[0].target.id + ' ' + entries[0].isIntersecting;\
               }).observe(document.getElementById('list'));\
             </script>",
        );
        assert_eq!(text_of(&browser, "out"), "abcde true false true true true en-US true");
        wait_for_text(&mut browser, "seen", "list true");
        assert_eq!(active(&browser).js_errors, 0);
        let _ = std::fs::remove_file(path);
    }
}
