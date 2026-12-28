use anyhow::{Context, Result, ensure};
use archangel_protocol::{
    device::{self, Device},
    service::{Notice, Summary},
    updates::Updates,
};
use serde_json::{Value, json};
use std::{
    env,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tauri::{
    AppHandle, Manager, RunEvent, WebviewWindowBuilder, WindowEvent,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::NewWindowResponse,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;

const TITLE: &str = "Archangel Protocol";
struct Desktop {
    device: Arc<Device>,
    updates: Arc<Updates>,
    background: AtomicBool,
    closing: AtomicBool,
    finished: AtomicBool,
}

fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
fn github(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}
fn internal(url: &url::Url) -> bool {
    matches!(
        (url.scheme(), url.host_str()),
        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
    ) && matches!(url.path(), "/" | "/index.html")
}
fn report(app: &AppHandle, text: String) {
    app.dialog()
        .message(text)
        .title(TITLE)
        .kind(MessageDialogKind::Error)
        .show(|_| {});
}

impl Desktop {
    fn login(&self, app: &AppHandle, b: &Value) -> Result<Value> {
        ensure!(
            self.device.service.is_some(),
            "Available only on this device"
        );
        ensure!(
            !cfg!(debug_assertions) && env::var_os("TAKTGEBER_DATA").is_none(),
            "Launch at login is only available in the installed app"
        );
        let launch = app.autolaunch();
        let want = b["value"]
            .as_bool()
            .context("Expected a login preference")?;
        let old = launch.is_enabled()?;
        let set = |on| {
            if on {
                launch.enable()
            } else {
                launch.disable()
            }
        };
        if want != old {
            set(want)?;
        }
        let result = self.device.call("setting", b);
        if result.is_err() && want != old {
            let _ = set(old);
        }
        result
    }

    fn call(&self, app: &AppHandle, act: &str, b: &Value) -> Result<Value> {
        ensure!(!self.closing.load(Ordering::Acquire), "Quitting the app");
        match act {
            "autoUpdate" => self
                .updates
                .enable(b["on"].as_bool().context("Expected an update preference")?)?,
            "checkUpdate" => self.updates.check(true),
            "openLink" => {
                let url = url::Url::parse(b["url"].as_str().context("Missing URL")?)?;
                ensure!(github(&url), "Only GitHub links can be opened");
                archangel_protocol::process::open_link(url.as_str())?;
            }
            "confirm" => {
                let msg = b["message"].as_str().context("Missing message")?;
                let yes = app
                    .dialog()
                    .message(msg)
                    .title(TITLE)
                    .buttons(MessageDialogButtons::OkCancel)
                    .blocking_show();
                return Ok(json!(yes));
            }
            "setting" if b["key"] == "login" => return self.login(app, b),
            _ => {
                let mut value = self.device.call(act, b)?;
                if act == "state" {
                    value["update"] = self.updates.state();
                }
                if act == "setting" && b["key"] == "background" {
                    self.background.store(b["value"] == true, Ordering::Release);
                }
                if self.device.restarting() {
                    quit(app);
                }
                return Ok(value);
            }
        }
        Ok(Value::Null)
    }
}
fn menu_action(app: &AppHandle, action: &str) {
    match action {
        "show" => show(app),
        "quit" => quit(app),
        _ => {
            if let Some((verb, id)) = action.split_once(':')
                && matches!(verb, "Start" | "Stop")
            {
                let app = app.clone();
                let id = id.to_owned();
                let act = verb.to_lowercase();
                thread::spawn(move || {
                    if act=="start" && !app.dialog().message("Start this workflow with its saved automation rules? This may immediately write to GitHub.").title(TITLE).buttons(MessageDialogButtons::OkCancel).blocking_show(){return;}
                    if let Err(e) = app.state::<Desktop>().call(&app, &act, &json!({"id":id})) {
                        report(&app, e.to_string());
                    }
                });
            }
        }
    }
}

#[tauri::command]
async fn tg(window: tauri::WebviewWindow, act: String, body: Value) -> Result<Value, String> {
    if window.label() != "main" || !window.url().is_ok_and(|u| internal(&u)) {
        return Err("Not allowed".into());
    }
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Desktop>()
            .call(&app, &act, &body)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn menu(app: &AppHandle, s: Option<&Summary>) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    let add = |id: &str, name: &str, enabled| {
        menu.append(&MenuItem::with_id(app, id, name, enabled, None::<&str>)?)
    };
    if let Some(s) = s {
        add(
            "summary",
            &format!("{} active, {} for you", s.running, s.mine),
            false,
        )?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        for (id, name, on) in &s.flows {
            let verb = if *on { "Stop" } else { "Start" };
            add(&format!("{verb}:{id}"), &format!("{verb}: {name}"), true)?;
        }
        if !s.flows.is_empty() {
            menu.append(&PredefinedMenuItem::separator(app)?)?;
        }
    }
    add("show", "Open Archangel Protocol", true)?;
    add("quit", "Quit", true)?;
    Ok(menu)
}
fn tray(app: &AppHandle) -> tauri::Result<()> {
    let mac = cfg!(target_os = "macos");
    let icon = if mac {
        Image::from_bytes(include_bytes!("../../assets/trayTemplate.png"))?
    } else {
        Image::from_bytes(include_bytes!("../../assets/tray.png"))?
    };
    TrayIconBuilder::with_id("status")
        .icon_templated(icon)
        .tooltip(TITLE)
        .menu(&menu(app, None)?)
        .show_menu_on_left_click(mac)
        .on_tray_icon_event(move |tray, event| {
            if !mac
                && matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                )
            {
                show(tray.app_handle());
            }
        })
        .on_menu_event(|app, event| menu_action(app, event.id().as_ref()))
        .build(app)?;
    Ok(())
}
fn refresh(app: &AppHandle, s: &Summary) {
    #[cfg(not(windows))]
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_badge_count((s.mine > 0).then_some(s.mine as i64));
    }
    if let Some(t) = app.tray_by_id("status") {
        let _ = t.set_tooltip(Some(format!(
            "{TITLE}: {} active, {} for you",
            s.running, s.mine
        )));
        #[cfg(target_os = "macos")]
        let _ = t.set_title(Some(if s.running == 0 {
            String::new()
        } else {
            format!(" {}", s.running)
        }));
        if let Ok(menu) = menu(app, Some(s)) {
            let _ = t.set_menu(Some(menu));
        }
    }
}
fn apply_status(app: &AppHandle, s: &Summary, awake: &mut Option<keepawake::KeepAwake>) {
    app.state::<Desktop>()
        .background
        .store(s.settings.background, Ordering::Release);
    if !s.settings.awake || !s.active() {
        *awake = None;
    } else if awake.is_none() {
        *awake = keepawake::Builder::default()
            .idle(true)
            .sleep(true)
            .app_name(TITLE)
            .app_reverse_domain("de.dorstdigital.archangel-protocol")
            .reason("Running workflows")
            .create()
            .ok();
    }
    if s.notifications.is_empty()
        || app
            .get_webview_window("main")
            .is_some_and(|w| w.is_focused().unwrap_or(false))
    {
        return;
    }
    for (title, body, _) in &s.notifications {
        let _ = app.notification().builder().title(title).body(body).show();
    }
}
fn next_status(app: &AppHandle, notice: &mut Notice) -> Option<Summary> {
    let desktop = app.state::<Desktop>();
    desktop.updates.check(false);
    let service = desktop.device.service.as_ref()?;
    if let Err(e) = service.engine.tick() {
        eprintln!("Scheduler: {e}");
    }
    notice
        .summary(service)
        .inspect_err(|e| eprintln!("Status: {e}"))
        .ok()
}
fn schedule(app: AppHandle) {
    let desktop = app.state::<Desktop>();
    let mut notice = Notice::default();
    let mut awake = None;
    let mut previous = None;
    if let Err(e) = desktop.device.init() {
        report(&app, e.to_string());
    }
    while !desktop.finished.load(Ordering::Acquire) {
        if desktop.closing.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        if let Some(s) = next_status(&app, &mut notice) {
            apply_status(&app, &s, &mut awake);
            let key = (s.running, s.mine, s.flows.clone());
            if previous.as_ref() != Some(&key) {
                refresh(&app, &s);
                previous = Some(key);
            }
        }
        thread::sleep(Duration::from_secs(3));
    }
}
fn quit(app: &AppHandle) {
    let Some(desktop) = app.try_state::<Desktop>() else {
        app.exit(1);
        return;
    };
    if desktop.closing.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        let d = app.state::<Desktop>();
        let n = d.device.running();
        if n>0 && !d.device.restarting() && !app.dialog()
            .message(format!("Active steps: {n}. Quit now? Unfinished steps will be retried on the next launch."))
            .title(TITLE).buttons(MessageDialogButtons::OkCancelCustom("Quit".into(),"Cancel".into())).blocking_show(){
            d.closing.store(false,Ordering::Release);return;
        }
        d.device.close();
        if let Err(e) = d.updates.install() {
            app.dialog()
                .message(format!("Update could not be installed: {e}"))
                .title(TITLE)
                .kind(MessageDialogKind::Error)
                .blocking_show();
        }
        d.finished.store(true, Ordering::Release);
        if d.device.restarting() {
            app.request_restart();
        } else {
            app.exit(0);
        }
    });
}
fn setup(app: &tauri::App) -> Result<()> {
    let dir = device::directory()?;
    let device = Device::open(&dir)?;
    let updates = Updates::new(
        &dir,
        device.budget.clone(),
        cfg!(feature = "custom-protocol") && !cfg!(debug_assertions),
    );
    app.manage(Desktop {
        device,
        updates,
        background: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        finished: AtomicBool::new(false),
    });
    WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
        .on_navigation(internal)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()?;
    if let Err(e) = tray(app.handle()) {
        eprintln!("System tray unavailable: {e}");
    }
    let handle = app.handle().clone();
    thread::Builder::new()
        .name("scheduler".into())
        .spawn(move || schedule(handle))?;
    Ok(())
}
fn window_event(win: &tauri::Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let Some(d) = win.try_state::<Desktop>() else {
        return;
    };
    if d.finished.load(Ordering::Acquire) {
        return;
    }
    api.prevent_close();
    if d.background.load(Ordering::Acquire) && win.app_handle().tray_by_id("status").is_some() {
        let _ = win.hide();
    } else {
        quit(win.app_handle());
    }
}
pub fn run() -> Result<()> {
    let mut builder = tauri::Builder::default();
    if env::var_os("TAKTGEBER_DATA").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)));
    }
    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .invoke_handler(tauri::generate_handler![tg])
        .setup(|app| {
            if let Err(e) = setup(app) {
                let handle = app.handle().clone();
                app.dialog()
                    .message(format!("Could not start Archangel Protocol.\n\n{e:#}"))
                    .kind(MessageDialogKind::Error)
                    .title(TITLE)
                    .show(move |_| handle.exit(1));
            }
            Ok(())
        })
        .on_window_event(window_event)
        .build(tauri::generate_context!())?;
    app.run(|app, event| match event {
        RunEvent::ExitRequested { api, code, .. }
            if code != Some(1)
                && app
                    .try_state::<Desktop>()
                    .is_some_and(|d| !d.finished.load(Ordering::Acquire)) =>
        {
            api.prevent_exit();
            quit(app);
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show(app),
        _ => {}
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_ui_and_explicit_github_links() {
        for link in [
            "tauri://localhost/index.html",
            "http://tauri.localhost/",
            "https://tauri.localhost/",
        ] {
            assert!(internal(&url::Url::parse(link).unwrap()));
        }
        assert!(github(
            &url::Url::parse("https://github.com/o/r/pull/42").unwrap()
        ));
        for link in [
            "file:///etc/hosts",
            "https://github.com.invalid/",
            "http://github.com/",
            "https://user@github.com/",
            "https://github.com:123/",
        ] {
            let u = url::Url::parse(link).unwrap();
            assert!(!internal(&u) && !github(&u));
        }
    }
}
