#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// ─────────────────────────────────────────────────────────────────────────────
//  GhostGPT v8 — Native right-click context menu AI switcher
// ─────────────────────────────────────────────────────────────────────────────

// FIX: ContextMenu is a TRAIT. Must be imported so its methods are in scope.
// Menu is the concrete struct that implements it.
use muda::{ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::WebViewBuilder;

struct AiSite { label: &'static str, url: &'static str }

const SITES: &[AiSite] = &[
    AiSite { label: "ChatGPT",  url: "https://chatgpt.com/" },
    AiSite { label: "Grok",     url: "https://grok.com/" },
    AiSite { label: "Claude",   url: "https://claude.ai/" },
    AiSite { label: "Gemini",   url: "https://gemini.google.com/app" },
    AiSite { label: "ArenaAi",  url: "https://lmarena.ai/" },
];

const START_URL: &str = "https://chatgpt.com/";

#[derive(Debug)]
enum UserEvent {
    ShowContextMenu { x: i32, y: i32 },
    Navigate(String),
}

// Only JS injected: suppress browser's own context menu, send cursor pos to Rust
const CONTEXT_MENU_BRIDGE_JS: &str = r#"
document.addEventListener('contextmenu', function(e) {
    e.preventDefault();
    window.ipc.postMessage(JSON.stringify({
        type: 'contextmenu',
        x: e.screenX,
        y: e.screenY
    }));
}, true);
"#;

const GHOSTBOOST_JS: &str = r#"
(() => {
  if (window.__GHOSTGPT_V8__) return;
  window.__GHOSTGPT_V8__ = true;

  const css = document.createElement('style');
  css.id = 'ghostgpt-v8';
  css.textContent = `
    *, *::before, *::after {
      animation-duration:        0.001ms !important;
      animation-delay:           0ms     !important;
      animation-iteration-count: 1       !important;
      transition-duration:       0.001ms !important;
      transition-delay:          0ms     !important;
      scroll-behavior:           auto    !important;
    }
    main article,
    div[data-testid^="conversation-turn-"],
    div[class*="group/conversation-turn"],
    [data-message-author-role] {
      contain: content !important;
      content-visibility: auto !important;
      will-change: auto !important;
    }
    .ghost-active-turn {
      will-change: transform !important;
      transform: translateZ(0) !important;
      contain: layout style paint !important;
    }
    body.ghost-streaming *:not(#ghost-input-zone):not(#ghost-input-zone *) {
      pointer-events: none !important;
    }
    video, canvas, iframe {
      contain: strict !important;
      content-visibility: auto !important;
    }
    .cursor, [data-testid="streaming-cursor"],
    span[class*="cursor"], span[class*="blink"],
    [class*="caret"], [class*="Caret"],
    [class*="result-streaming"] > :last-child::after {
      animation: none !important;
      opacity: 1 !important;
    }
    nav *, aside * {
      transition-duration: 0.001ms !important;
      pointer-events: none !important;
    }
    body:not(.ghost-streaming) nav *,
    body:not(.ghost-streaming) aside * {
      pointer-events: auto !important;
    }
  `;
  document.documentElement.appendChild(css);

  const _scrollIntoView = Element.prototype.scrollIntoView;
  let sivPending = null, sivScheduled = false;
  Element.prototype.scrollIntoView = function(arg) {
    const smooth = arg && typeof arg === 'object' && arg.behavior === 'smooth';
    if (smooth && !document.body.classList.contains('ghost-streaming')) return _scrollIntoView.call(this, arg);
    sivPending = this;
    if (!sivScheduled) {
      sivScheduled = true;
      requestAnimationFrame(() => {
        sivScheduled = false;
        if (sivPending) {
          let el = sivPending; sivPending = null;
          let parent = el.parentElement;
          while (parent && parent !== document.body) {
            const st = getComputedStyle(parent);
            if ((st.overflow + st.overflowY).includes('auto') || (st.overflow + st.overflowY).includes('scroll')) {
              parent.scrollTop = el.offsetTop - parent.clientHeight + el.offsetHeight + 24; return;
            }
            parent = parent.parentElement;
          }
          window.scrollTo({ top: el.offsetTop - window.innerHeight + el.offsetHeight + 24 });
        }
      });
    }
  };

  const _RO = window.ResizeObserver;
  let roFlushTimer = null;
  const roPending = [];
  class GhostRO {
    constructor(cb) {
      this._cb = cb;
      this._obs = new _RO((entries, obs) => {
        if (document.body.classList.contains('ghost-streaming')) {
          const idx = roPending.findIndex(p => p.obs === this);
          if (idx >= 0) roPending[idx].entries = entries; else roPending.push({ obs: this, entries, observer: obs });
          clearTimeout(roFlushTimer); roFlushTimer = setTimeout(flushRO, 150);
        } else { cb(entries, obs); }
      });
    }
    observe(el, opts) { this._obs.observe(el, opts); }
    unobserve(el)     { this._obs.unobserve(el); }
    disconnect()      { this._obs.disconnect(); }
  }
  function flushRO() { const b = roPending.splice(0); for (const {obs,entries,observer} of b) { try { obs._cb(entries,observer); } catch(_){} } }
  window.ResizeObserver = GhostRO;

  let streamingActive = false, activeTurnEl = null, streamEndTimer = null;
  function setStreaming(on, turnEl) {
    if (on === streamingActive && (!on || turnEl === activeTurnEl)) return;
    clearTimeout(streamEndTimer);
    if (on) {
      streamingActive = true; document.body.classList.add('ghost-streaming');
      if (activeTurnEl && activeTurnEl !== turnEl) activeTurnEl.classList.remove('ghost-active-turn');
      activeTurnEl = turnEl; if (turnEl) turnEl.classList.add('ghost-active-turn');
    } else {
      streamEndTimer = setTimeout(() => {
        streamingActive = false; document.body.classList.remove('ghost-streaming');
        if (activeTurnEl) { activeTurnEl.classList.remove('ghost-active-turn'); activeTurnEl = null; }
        flushRO(); if (typeof gc === 'function') { try { gc(); } catch(_){} }
      }, 400);
    }
  }
  const streamObs = new MutationObserver(mutations => {
    for (const m of mutations) {
      if (m.type === 'attributes') {
        const el = m.target;
        if (el.classList.contains('result-streaming') || el.dataset.testid === 'streaming-cursor') {
          let turn = el;
          while (turn && turn !== document.body) {
            if (turn.dataset && turn.dataset.testid && turn.dataset.testid.startsWith('conversation-turn-')) break;
            if (turn.dataset && turn.dataset.messageAuthorRole) break;
            turn = turn.parentElement;
          }
          setStreaming(true, turn || el); return;
        }
      }
    }
    if (!document.querySelector('[data-testid="streaming-cursor"], .result-streaming')) setStreaming(false, null);
  });
  streamObs.observe(document.documentElement, { subtree:true, attributes:true, attributeFilter:['class','data-testid'], childList:false });

  const _raf = window.requestAnimationFrame.bind(window);
  const _caf = window.cancelAnimationFrame.bind(window);
  let lastInteract = performance.now(), rafSlow = false;
  const rafMap = new Map();
  let fakeId = 1;
  window.requestAnimationFrame = function(cb) {
    const id = fakeId++;
    if (rafSlow && !streamingActive) { const t = setTimeout(() => { rafMap.delete(id); _raf(cb); }, 150); rafMap.set(id, {type:'t',id:t}); }
    else { rafMap.set(id, {type:'r',id:_raf(cb)}); }
    return id;
  };
  window.cancelAnimationFrame = function(id) {
    const e = rafMap.get(id); if (!e) { _caf(id); return; }
    rafMap.delete(id); e.type==='r' ? _caf(e.id) : clearTimeout(e.id);
  };
  ['pointerdown','keydown','wheel'].forEach(ev => window.addEventListener(ev, () => { lastInteract=performance.now(); rafSlow=false; }, {passive:true,capture:true}));
  setInterval(() => { rafSlow = !streamingActive && (performance.now()-lastInteract>3000); }, 1000);

  const _si=window.setInterval.bind(window), _st=window.setTimeout.bind(window);
  window.setInterval = (fn,ms,...a) => _si(fn, (typeof ms==='number'&&ms>=1&&ms<50)?50:ms, ...a);
  window.setTimeout  = (fn,ms,...a) => _st(fn, (typeof ms==='number'&&ms>=1&&ms<16)?16:ms, ...a);

  const TURN_SEL = 'main article,div[data-testid^="conversation-turn-"],div[class*="group/conversation-turn"],[data-message-author-role]';
  function stamp(el) { if (el._gv8) return; el._gv8=true; el.style.contain='content'; el.style.contentVisibility='auto'; }
  function stampAll(root) {
    const list = root===document ? document.querySelectorAll(TURN_SEL) : root.matches?.(TURN_SEL)?[root]:root.querySelectorAll?.(TURN_SEL)??[];
    for (const el of list) stamp(el);
  }
  let mainObs=null;
  function attachObs(c) {
    mainObs?.disconnect();
    mainObs = new MutationObserver(ms => { for(const m of ms) for(const n of m.addedNodes) if(n.nodeType===1) stampAll(n); });
    mainObs.observe(c, {childList:true,subtree:false});
  }
  function findContainer() {
    return document.querySelector('[data-testid="conversation-turns"],[class*="conversation-turns"],main>div>div')
        ?? document.querySelector('main')?.firstElementChild ?? null;
  }
  function boot() {
    const c = findContainer();
    if (c) { stampAll(document); attachObs(c); return; }
    const w = new MutationObserver(() => { const c2=findContainer(); if(c2){w.disconnect();stampAll(document);attachObs(c2);} });
    w.observe(document.documentElement,{childList:true,subtree:false});
  }
  if (typeof gc==='function') setInterval(()=>{ if(!streamingActive&&rafSlow){try{gc();}catch(_){}} },30000);
  let lastHref=location.href;
  new MutationObserver(()=>{ if(location.href!==lastHref){lastHref=location.href;setTimeout(boot,350);} }).observe(document.documentElement,{childList:true,subtree:false});
  boot();
})();
"#;

fn main() -> wry::Result<()> {
    let event_loop: EventLoop<UserEvent> = EventLoopBuilder::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("GhostGPT")
        .with_inner_size(LogicalSize::new(1280.0_f64, 860.0_f64))
        .with_resizable(true)
        .build(&event_loop)
        .expect("window creation failed");

    // ── Build native OS context menu ──────────────────────────────────────────
    // Menu is the concrete struct; ContextMenu is the trait (imported above)
    // that provides show_context_menu_for_hwnd etc.
    let context_menu = Menu::new();

    let header = MenuItem::new("── Switch AI ──", false, None);
    context_menu.append(&header).unwrap();
    context_menu.append(&PredefinedMenuItem::separator()).unwrap();

    let mut nav_items: Vec<(muda::MenuId, &'static str)> = Vec::new();
    for site in SITES {
        let item = MenuItem::new(site.label, true, None);
        nav_items.push((item.id().clone(), site.url));
        context_menu.append(&item).unwrap();
    }

    context_menu.append(&PredefinedMenuItem::separator()).unwrap();
    let reload_item = MenuItem::new("Reload page", true, None);
    let reload_id = reload_item.id().clone();
    context_menu.append(&reload_item).unwrap();

    // ── Register with OS window ───────────────────────────────────────────────
    #[cfg(target_os = "windows")]
    unsafe {
        use tao::platform::windows::WindowExtWindows;
        context_menu.init_for_hwnd(window.hwnd() as isize).unwrap();
    }
    #[cfg(target_os = "linux")]
    unsafe {
        use tao::platform::unix::WindowExtUnix;
        context_menu.init_for_gtk_window(&window.gtk_window(), None).unwrap();
    }

    // ── MenuEvent thread → event loop ─────────────────────────────────────────
    {
        let proxy = proxy.clone();
        let nav_items = nav_items.clone();
        let reload_id = reload_id.clone();
        std::thread::spawn(move || {
            let recv = MenuEvent::receiver();
            loop {
                if let Ok(ev) = recv.recv() {
                    if ev.id == reload_id {
                        let _ = proxy.send_event(UserEvent::Navigate("__reload__".into()));
                        continue;
                    }
                    for (id, url) in &nav_items {
                        if &ev.id == id {
                            let _ = proxy.send_event(UserEvent::Navigate((*url).to_string()));
                            break;
                        }
                    }
                }
            }
        });
    }

    // ── IPC: webview → Rust (wry 0.47 passes Request<String>) ────────────────
    let proxy_ipc = proxy.clone();
    let ipc_handler = move |msg: wry::http::Request<String>| {
        let body = msg.body();
        if body.contains("\"contextmenu\"") {
            let x = parse_json_int(body, "x").unwrap_or(0);
            let y = parse_json_int(body, "y").unwrap_or(0);
            let _ = proxy_ipc.send_event(UserEvent::ShowContextMenu { x, y });
        }
    };

    let init_js = format!("{}\n{}", GHOSTBOOST_JS, CONTEXT_MENU_BRIDGE_JS);

    let webview = WebViewBuilder::new()
        .with_url(START_URL)
        .with_initialization_script(&init_js)
        .with_ipc_handler(ipc_handler)
        .build(&window)?;

    // ── Event loop ────────────────────────────────────────────────────────────
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::Exit;
            }

            Event::UserEvent(UserEvent::ShowContextMenu { x, y }) => {
                // position: PhysicalPosition<f64> then .into() → dpi::Position
                let pos = muda::dpi::PhysicalPosition::new(x as f64, y as f64);

                #[cfg(target_os = "windows")]
                unsafe {
                    use tao::platform::windows::WindowExtWindows;
                    // ContextMenu trait must be in scope (imported at top)
                    context_menu.show_context_menu_for_hwnd(
                        window.hwnd() as isize,
                        Some(pos.into()),
                    );
                }

                #[cfg(target_os = "linux")]
                {
                    use tao::platform::unix::WindowExtUnix;
                    context_menu.show_context_menu_for_gtk_window(
                        &window.gtk_window(),
                        Some(pos.into()),
                    );
                }

                #[cfg(target_os = "macos")]
                unsafe {
                    use tao::platform::macos::WindowExtMacOS;
                    // macOS uses ns_view, not ns_window
                    context_menu.show_context_menu_for_nsview(
                        window.ns_view(),
                        Some(pos.into()),
                    );
                }
            }

            Event::UserEvent(UserEvent::Navigate(url)) => {
                if url == "__reload__" {
                    let _ = webview.evaluate_script("window.location.reload();");
                } else {
                    let _ = webview.evaluate_script(&format!("window.location.href={:?};", url));
                }
            }

            _ => {}
        }
    });
}

fn parse_json_int(json: &str, key: &str) -> Option<i32> {
    let needle = format!("\"{}\"", key);
    let start  = json.find(&needle)? + needle.len();
    let rest   = json[start..].trim_start().strip_prefix(':')?.trim_start();
    let end    = rest.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(rest.len());
    rest[..end].parse().ok()
}
