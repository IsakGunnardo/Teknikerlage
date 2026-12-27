//! Teknikerläget som program för Windows och Mac.
//!
//! Huvudfönstret visar Teknikerläget, antingen från programmets inbyggda motor ("Den här datorn",
//! fungerar utan internet, fristående eller kopplad till planeringsappen – se engine.rs) eller direkt
//! från en församlings planeringsapp på nätet. Programmet lägger till det en webbläsare inte klarar:
//! - väggen (projektorbilden) öppnas automatiskt i helskärm på rätt skärm,
//! - inställningar med anslutningar till en eller flera församlingar,
//! - start med datorn, helskärm och en meny med kortkommandon.

mod engine;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::webview::{NewWindowFeatures, NewWindowResponse};
use tauri::window::Monitor;
use tauri::{AppHandle, Manager, Runtime, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Teknikerlägets bakgrundsfärg (#0F1513).
const BG: tauri::window::Color = tauri::window::Color(15, 21, 19, 255);
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as _};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt as _;

const MAIN: &str = "main";
const SETTINGS: &str = "settings";
const SETTINGS_PAGE: &str = "installningar.html";
const UPDATE: &str = "uppdatering";
const UPDATE_PAGE: &str = "uppdatering.html";
const STARTING_PAGE: &str = "startar.html";
/// "Församlingen" som är programmets inbyggda motor på den här datorn.
pub const LOCAL_ID: &str = "lokal";
/// Var programmets egna sidor (ui/) finns.
#[cfg(windows)]
const LOCAL_ORIGIN: &str = "http://tauri.localhost";
#[cfg(not(windows))]
const LOCAL_ORIGIN: &str = "tauri://localhost";

// ---------------------------------------------------------------------------
// Inställningar (sparas som JSON i programmets inställningsmapp)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub connections: Vec<Connection>,
    /// Id för den församling som är vald.
    pub active: Option<String>,
    /// Vilken skärm som är väggen (nyckel från list_monitors). Tomt = automatiskt.
    pub wall_monitor: Option<String>,
    pub open_wall_on_start: bool,
    pub start_with_computer: bool,
    pub start_fullscreen: bool,
    /// "Den här datorn" har valts automatiskt en gång (vid första start med motorn). Sedan bestämmer användaren.
    pub local_offered: bool,
}

impl Settings {
    fn local_active(&self) -> bool {
        self.active.as_deref() == Some(LOCAL_ID)
    }

    fn active_connection(&self) -> Option<&Connection> {
        let id = self.active.as_ref()?;
        self.connections.iter().find(|c| &c.id == id)
    }
}

struct AppState {
    settings: Mutex<Settings>,
    /// Ursprunget (https://värd) som huvudfönstret får visa. Allt annat öppnas i webbläsaren.
    allowed_origin: Arc<Mutex<Option<String>>>,
    /// Etikett på det fönster som just nu är väggen.
    wall_label: Mutex<Option<String>>,
    counter: AtomicU32,
    /// Väggen har öppnats automatiskt vid start (görs bara en gång).
    started_wall: std::sync::atomic::AtomicBool,
    /// Skärmen som väggen visas på just nu (nyckel), eller None (vanligt fönster / ingen vägg).
    wall_on: Mutex<Option<String>>,
    /// Väggens skärm försvann (eller den valda skärmen saknades): väggen är gömd tills teknikern valt skärm.
    wall_lost: std::sync::atomic::AtomicBool,
    /// En skärm som kopplades in medan väggen var gömd (projektorn tillbaka?).
    wall_returned: Mutex<Option<String>>,
}

fn settings_path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("installningar.json"))
}

fn load_settings<R: Runtime>(app: &AppHandle<R>) -> Settings {
    let mut s: Settings = settings_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // Första start med motorn (ny installation eller uppdatering från en version utan den): börja på
    // "Den här datorn" med välkomstsidan. Församlingar på nätet finns kvar under Inställningar.
    if engine::available() && !s.local_offered {
        s.active = Some(LOCAL_ID.to_string());
        s.local_offered = true;
        let _ = write_settings(app, &s);
    }
    s
}

fn write_settings<R: Runtime>(app: &AppHandle<R>, s: &Settings) -> Result<(), String> {
    let path = settings_path(app).ok_or("Hittar ingen plats att spara inställningarna på.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Kunde inte skapa mappen: {e}"))?;
    }
    let json = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("Kunde inte spara inställningarna: {e}"))
}

/// Gör om det användaren skrev till en ren adress, t.ex. "unisono.se/" → "https://unisono.se".
fn normalize_url(input: &str) -> Result<String, String> {
    let t = input.trim();
    let with_scheme = if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else {
        format!("https://{t}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| format!("\"{t}\" ser inte ut som en adress."))?;
    let host = url.host_str().ok_or("Adressen saknar värdnamn.")?.to_string();
    let local = host == "localhost" || host == "127.0.0.1";
    if url.scheme() != "https" && !local {
        return Err("Adressen måste börja med https://".into());
    }
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{}://{}{}", url.scheme(), host, port))
}

fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

// ---------------------------------------------------------------------------
// Skärmar
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MonitorInfo {
    key: String,
    label: String,
    primary: bool,
}

fn monitor_key(m: &Monitor) -> String {
    let p = m.position();
    format!("{}@{},{}", m.name().cloned().unwrap_or_default(), p.x, p.y)
}

fn same_monitor(a: &Monitor, b: &Monitor) -> bool {
    a.position() == b.position() && a.size() == b.size()
}

fn monitors_sorted<R: Runtime>(app: &AppHandle<R>) -> (Vec<Monitor>, Option<Monitor>) {
    let mut all = app.available_monitors().unwrap_or_default();
    all.sort_by_key(|m| (m.position().x, m.position().y));
    (all, app.primary_monitor().ok().flatten())
}

/// Skärmen som ska vara väggen: den som valts i inställningarna, annars första skärmen
/// som inte är huvudskärmen. None om det bara finns en skärm (då visas väggen i ett vanligt fönster).
/// Som wall_monitor, men säger också om skärmen som teknikern valt saknas (då ska teknikern välja,
/// i stället för att väggen hamnar på en gissad skärm).
fn wall_monitor_checked<R: Runtime>(app: &AppHandle<R>) -> (Option<Monitor>, bool) {
    let (all, primary) = monitors_sorted(app);
    if all.len() < 2 {
        return (None, false);
    }
    let wanted = app.state::<AppState>().settings.lock().unwrap().wall_monitor.clone();
    if let Some(key) = wanted.filter(|k| !k.is_empty()) {
        if let Some(m) = all.iter().find(|m| monitor_key(m) == key) {
            return (Some(m.clone()), false);
        }
        let fallback = all.into_iter().find(|m| primary.as_ref().map_or(true, |p| !same_monitor(m, p)));
        return (fallback, true);
    }
    (all.into_iter().find(|m| primary.as_ref().map_or(true, |p| !same_monitor(m, p))), false)
}

fn monitor_infos<R: Runtime>(app: &AppHandle<R>) -> Vec<MonitorInfo> {
    let (all, primary) = monitors_sorted(app);
    all.iter()
        .enumerate()
        .map(|(i, m)| {
            let is_primary = primary.as_ref().is_some_and(|p| same_monitor(m, p));
            let s = m.size();
            let name = m.name().map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && !n.starts_with('\\'));
            MonitorInfo {
                key: monitor_key(m),
                label: format!(
                    "Skärm {}{} – {}×{}{}",
                    i + 1,
                    name.map(|n| format!(" ({n})")).unwrap_or_default(),
                    s.width,
                    s.height,
                    if is_primary { " · huvudskärm" } else { "" }
                ),
                primary: is_primary,
            }
        })
        .collect()
}

#[tauri::command]
fn list_monitors(app: AppHandle) -> Vec<MonitorInfo> {
    monitor_infos(&app)
}

/// Visar en stor siffra på varje skärm i några sekunder, så man ser vilken som är vilken.
#[tauri::command]
fn identify_monitors(app: AppHandle) {
    identify(&app)
}

fn identify<R: Runtime>(app: &AppHandle<R>) {
    let (all, _) = monitors_sorted(app);
    let mut labels = Vec::new();
    for (i, m) in all.iter().enumerate() {
        let scale = m.scale_factor();
        let (w, h) = (360.0, 300.0);
        let x = m.position().x as f64 / scale + (m.size().width as f64 / scale - w) / 2.0;
        let y = m.position().y as f64 / scale + (m.size().height as f64 / scale - h) / 2.0;
        let label = format!("identify-{}", app.state::<AppState>().counter.fetch_add(1, Ordering::Relaxed));
        let url = WebviewUrl::App(format!("skarm.html?n={}", i + 1).into());
        if WebviewWindowBuilder::new(app, &label, url)
            .title("Skärm")
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .inner_size(w, h)
            .position(x, y)
            .build()
            .is_ok()
        {
            labels.push(label);
        }
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(4));
        for l in labels {
            if let Some(w) = app2.get_webview_window(&l) {
                let _ = w.close();
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Väggen (projektorbilden)
// ---------------------------------------------------------------------------

/// Skapar väggens fönster. `features` finns när Teknikerläget själv öppnade väggen med
/// window.open – då måste det nya fönstret dela webbmotor med huvudfönstret.
fn build_wall<R: Runtime>(
    app: &AppHandle<R>,
    url: Url,
    features: Option<NewWindowFeatures>,
) -> tauri::Result<WebviewWindow<R>> {
    let state = app.state::<AppState>();
    // Bara en vägg åt gången.
    if let Some(old) = state.wall_label.lock().unwrap().take() {
        if let Some(w) = app.get_webview_window(&old) {
            let _ = w.destroy();
        }
    }
    let label = format!("wall-{}", state.counter.fetch_add(1, Ordering::Relaxed));
    let (monitor, missing) = wall_monitor_checked(app);

    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url));
    if let Some(f) = features {
        builder = builder.window_features(f);
    }
    builder = builder.title("Väggen");
    builder = match &monitor {
        Some(m) => {
            let scale = m.scale_factor();
            builder
                .decorations(false)
                .position(m.position().x as f64 / scale, m.position().y as f64 / scale)
                .inner_size(m.size().width as f64 / scale, m.size().height as f64 / scale)
        }
        // En skärm (t.ex. vid test på en bärbar dator): ett vanligt fönster.
        None => builder.decorations(true).inner_size(1280.0, 720.0),
    };
    // Den valda skärmen saknas: göm väggen och låt teknikern välja (Teknikerläget visar frågan).
    if missing {
        builder = builder.visible(false);
    }
    let window = builder.build()?;
    #[cfg(not(target_os = "macos"))]
    let _ = window.remove_menu();
    if monitor.is_some() && !missing {
        let _ = window.set_fullscreen(true);
    }
    *state.wall_label.lock().unwrap() = Some(label.clone());
    *state.wall_on.lock().unwrap() = if missing { None } else { monitor.as_ref().map(monitor_key) };
    state.wall_lost.store(missing, Ordering::Relaxed);
    *state.wall_returned.lock().unwrap() = None;
    push_wall_status(app);
    watch_wall_close(app, label);
    // Huvudfönstret behåller fokus, så att teknikern kan bläddra direkt.
    if let Some(main) = app.get_webview_window(MAIN) {
        let _ = main.set_focus();
    }
    Ok(window)
}

/// Teknikerlägets "Stäng projektorfönster" gör window.close() i väggen, vilket webbmotorn ignorerar
/// i ett programfönster. Väggsidan sätter då ?stangd=1 i sin adress; här kollar vi adressen och
/// stänger fönstret på riktigt. Tråden slutar när fönstret är borta.
fn watch_wall_close<R: Runtime>(app: &AppHandle<R>, label: String) {
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let Some(w) = app.get_webview_window(&label) else { return };
        let closed = w.url().map(|u| u.query_pairs().any(|(k, v)| k == "stangd" && v == "1")).unwrap_or(false);
        if closed {
            let state = app.state::<AppState>();
            let mut current = state.wall_label.lock().unwrap();
            if current.as_deref() == Some(label.as_str()) {
                *current = None;
            }
            drop(current);
            *state.wall_on.lock().unwrap() = None;
            state.wall_lost.store(false, Ordering::Relaxed);
            let _ = w.set_fullscreen(false);
            let _ = w.destroy();
            push_wall_status(&app);
            if let Some(main) = app.get_webview_window(MAIN) {
                let _ = main.set_focus();
            }
            return;
        }
    });
}

/// Adressen som huvudfönstret visar: motorn på datorn eller församlingens planeringsapp.
fn active_base<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let s = app.state::<AppState>().settings.lock().unwrap().clone();
    if s.local_active() {
        engine::base_url(app)
    } else {
        s.active_connection().map(|c| c.url.clone())
    }
}

fn open_wall<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let base = active_base(app).ok_or("Välj en församling under Inställningar först.")?;
    let url = Url::parse(&format!("{base}/projektor")).map_err(|e| e.to_string())?;
    build_wall(app, url, None).map(|_| ()).map_err(|e| e.to_string())
}

fn close_wall<R: Runtime>(app: &AppHandle<R>) {
    if let Some(label) = app.state::<AppState>().wall_label.lock().unwrap().take() {
        if let Some(w) = app.get_webview_window(&label) {
            let _ = w.close();
        }
    }
}

#[tauri::command]
fn wall_open(app: AppHandle) -> Result<(), String> {
    open_wall(&app)
}

#[tauri::command]
fn engine_available() -> bool {
    engine::available()
}

#[tauri::command]
fn show_settings(app: AppHandle) {
    open_settings(&app)
}

/// Försök igen (från startsidan när motorn inte startade).
#[tauri::command]
fn retry(app: AppHandle) -> Result<(), String> {
    show_active(&app)
}

// ---------------------------------------------------------------------------
// Huvudfönstret och anslutningar
// ---------------------------------------------------------------------------

fn tech_url(c: &Connection) -> Option<Url> {
    Url::parse(&format!("{}/teknik", c.url)).ok()
}

/// Programmet hette "Tekniker" till och med 0.4.6 och "Starta med datorn" sparades under det namnet.
/// Flytta över det, så att programmet inte startar två gånger. (I Windows sköter installationen det.)
#[cfg(target_os = "macos")]
fn move_old_autostart(app: &AppHandle, wanted: bool) {
    let Some(home) = std::env::var_os("HOME") else { return };
    let old = std::path::Path::new(&home).join("Library/LaunchAgents/Tekniker.plist");
    if old.exists() && std::fs::remove_file(&old).is_ok() && wanted {
        let _ = app.autolaunch().enable();
    }
}

/// Startar motorn i bakgrunden (en "startar"-sida visas så länge) och visar sedan Teknikerläget.
fn show_local<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let main = app.get_webview_window(MAIN).ok_or("Huvudfönstret saknas.")?;
    let _ = main.set_title("Unisono - Stage – den här datorn");
    if let Some(start) = engine::start_url(app, "/teknik") {
        // Redan igång.
        let url = Url::parse(&start).map_err(|e| e.to_string())?;
        *state.allowed_origin.lock().unwrap() = Some(origin_of(&url));
        return main.navigate(url).map_err(|e| e.to_string());
    }
    let wait = Url::parse(&format!("{LOCAL_ORIGIN}/{STARTING_PAGE}")).map_err(|e| e.to_string())?;
    let _ = main.navigate(wait);
    let app = app.clone();
    std::thread::spawn(move || {
        let result = engine::ensure_started(&app).and_then(|_| engine::start_url(&app, "/teknik").ok_or_else(|| "Motorn startade inte.".to_string()));
        let Some(main) = app.get_webview_window(MAIN) else { return };
        match result.and_then(|u| Url::parse(&u).map_err(|e| e.to_string())) {
            Ok(url) => {
                *app.state::<AppState>().allowed_origin.lock().unwrap() = Some(origin_of(&url));
                let _ = main.navigate(url);
                let open = app.state::<AppState>().settings.lock().unwrap().open_wall_on_start;
                if open && !app.state::<AppState>().started_wall.swap(true, Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(800));
                    let _ = open_wall(&app);
                }
            }
            Err(e) => {
                let mut url = Url::parse(&format!("{LOCAL_ORIGIN}/{STARTING_PAGE}")).unwrap();
                url.query_pairs_mut().append_pair("fel", &e);
                let _ = main.navigate(url);
            }
        }
    });
    Ok(())
}

/// Låter huvudfönstret visa den valda församlingen (eller inställningarna om ingen är vald).
fn show_active<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.settings.lock().unwrap().local_active() {
        return show_local(app);
    }
    let target = state.settings.lock().unwrap().active_connection().and_then(tech_url);
    let main = app.get_webview_window(MAIN).ok_or("Huvudfönstret saknas.")?;
    match target {
        Some(url) => {
            *state.allowed_origin.lock().unwrap() = Some(origin_of(&url));
            if let Some(name) = state.settings.lock().unwrap().active_connection().map(|c| c.name.clone()) {
                let _ = main.set_title(&format!("Unisono - Stage – {name}"));
            }
            main.navigate(url).map_err(|e| e.to_string())
        }
        None => {
            *state.allowed_origin.lock().unwrap() = None;
            let _ = main.set_title("Unisono - Stage – välj församling");
            let url = Url::parse(&format!("{LOCAL_ORIGIN}/{SETTINGS_PAGE}?forsta=1")).map_err(|e| e.to_string())?;
            main.navigate(url).map_err(|e| e.to_string())
        }
    }
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(app: AppHandle, state: tauri::State<'_, AppState>, mut settings: Settings) -> Result<Settings, String> {
    for c in settings.connections.iter_mut() {
        c.url = normalize_url(&c.url)?;
        c.name = c.name.trim().to_string();
        if c.name.is_empty() {
            c.name = c.url.trim_start_matches("https://").to_string();
        }
    }
    if settings.active.as_ref().is_some_and(|a| a != LOCAL_ID && !settings.connections.iter().any(|c| &c.id == a)) {
        settings.active = None;
    }
    if settings.active.is_none() {
        settings.active = if engine::available() {
            Some(LOCAL_ID.to_string())
        } else {
            settings.connections.first().map(|c| c.id.clone())
        };
    }
    write_settings(&app, &settings)?;

    let autostart = app.autolaunch();
    let enabled = autostart.is_enabled().unwrap_or(false);
    if settings.start_with_computer && !enabled {
        autostart.enable().map_err(|e| format!("Kunde inte slå på start med datorn: {e}"))?;
    } else if !settings.start_with_computer && enabled {
        let _ = autostart.disable();
    }

    *state.settings.lock().unwrap() = settings.clone();
    Ok(settings)
}

/// Byter till en församling och visar dess Teknikerläge i huvudfönstret.
#[tauri::command]
fn connect(app: AppHandle, state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    {
        let mut s = state.settings.lock().unwrap();
        if id != LOCAL_ID && !s.connections.iter().any(|c| c.id == id) {
            return Err("Församlingen finns inte längre.".into());
        }
        s.active = Some(id);
        write_settings(&app, &s)?;
    }
    close_wall(&app);
    show_active(&app)?;
    if let Some(w) = app.get_webview_window(SETTINGS) {
        let _ = w.close();
    }
    if let Some(main) = app.get_webview_window(MAIN) {
        let _ = main.set_focus();
    }
    Ok(())
}

fn open_settings<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(SETTINGS) {
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App(SETTINGS_PAGE.into()))
        .title("Inställningar")
        .background_color(BG)
        .theme(Some(tauri::Theme::Dark))
        .inner_size(760.0, 700.0)
        .min_inner_size(520.0, 480.0)
        .build();
    #[cfg(not(target_os = "macos"))]
    if let Ok(w) = built {
        let _ = w.remove_menu();
    }
    #[cfg(target_os = "macos")]
    let _ = built;
}

// ---------------------------------------------------------------------------
// Uppdateringar: nya versioner hämtas från GitHub-releasen (latest.json), kontrolleras mot
// programmets publika nyckel och installeras utan att man behöver ladda ner något själv.
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct UpdateInfo {
    current: String,
    version: Option<String>,
    notes: Option<String>,
    date: Option<String>,
}

fn open_update<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(UPDATE) {
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, UPDATE, WebviewUrl::App(UPDATE_PAGE.into()))
        .title("Uppdateringar")
        .background_color(BG)
        .theme(Some(tauri::Theme::Dark))
        .inner_size(520.0, 460.0)
        .min_inner_size(420.0, 380.0)
        .build();
    #[cfg(not(target_os = "macos"))]
    if let Ok(w) = built {
        let _ = w.remove_menu();
    }
    #[cfg(target_os = "macos")]
    let _ = built;
}

fn friendly_update_error(e: &tauri_plugin_updater::Error) -> String {
    match e {
        tauri_plugin_updater::Error::Reqwest(_) | tauri_plugin_updater::Error::Network(_) => {
            "Ingen kontakt med servern. Kontrollera att datorn är ansluten till internet.".into()
        }
        _ => format!("Kunde inte söka efter uppdateringar ({e})."),
    }
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<UpdateInfo, String> {
    use tauri_plugin_updater::UpdaterExt;
    let current = app.package_info().version.to_string();
    let update = match app.updater().map_err(|e| e.to_string())?.check().await {
        Ok(u) => u,
        // Ingen release med uppdateringsfiler än: det finns alltså inget nytt att hämta.
        Err(tauri_plugin_updater::Error::ReleaseNotFound) => None,
        Err(e) => return Err(friendly_update_error(&e)),
    };
    Ok(match update {
        Some(u) => UpdateInfo { current, version: Some(u.version.clone()), notes: u.body.clone(), date: u.date.map(|d| d.to_string()) },
        None => UpdateInfo { current, version: None, notes: None, date: None },
    })
}

/// Laddar ner och installerar den nya versionen. Skickar "uppdatering-framsteg" (hämtat, totalt) under tiden
/// och startar om programmet när den är installerad.
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    use tauri::Emitter;
    use tauri_plugin_updater::UpdaterExt;
    let Some(update) = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| friendly_update_error(&e))?
    else {
        return Err("Det finns ingen ny version.".into());
    };
    let mut done: u64 = 0;
    let progress_app = app.clone();
    update
        .download_and_install(
            move |chunk, total| {
                done += chunk as u64;
                let _ = progress_app.emit_to(UPDATE, "uppdatering-framsteg", (done, total));
            },
            || {},
        )
        .await
        .map_err(|e| format!("Uppdateringen misslyckades: {e}"))?;
    let _ = app.emit_to(UPDATE, "uppdatering-klar", ());
    // Ge sidan en stund att visa "Startar om …".
    std::thread::sleep(std::time::Duration::from_millis(800));
    app.restart();
}

// ---------------------------------------------------------------------------
// Meny
// ---------------------------------------------------------------------------

fn build_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let settings = MenuItemBuilder::with_id("settings", "Inställningar …")
        .accelerator("CmdOrCtrl+,")
        .build(app)?;
    let updates = MenuItemBuilder::with_id("updates", "Sök efter uppdateringar …").build(app)?;
    let reload = MenuItemBuilder::with_id("reload", "Ladda om").accelerator("CmdOrCtrl+R").build(app)?;
    let fullscreen = MenuItemBuilder::with_id("fullscreen", "Helskärm").accelerator("F11").build(app)?;
    let quit = MenuItemBuilder::with_id("quit", "Avsluta").accelerator("CmdOrCtrl+Q").build(app)?;
    let wall_open = MenuItemBuilder::with_id("wall_open", "Öppna väggen")
        .accelerator("CmdOrCtrl+Shift+P")
        .build(app)?;
    let wall_close = MenuItemBuilder::with_id("wall_close", "Stäng väggen").build(app)?;
    let identify = MenuItemBuilder::with_id("identify", "Identifiera skärmar").build(app)?;

    let arkiv = SubmenuBuilder::new(app, "Arkiv")
        .item(&settings)
        .item(&updates)
        .separator()
        .item(&reload)
        .item(&fullscreen)
        .separator()
        .item(&quit)
        .build()?;
    // Utan Redigera-menyn fungerar inte kopiera/klistra in på Mac.
    let redigera = SubmenuBuilder::new(app, "Redigera")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let vaggen = SubmenuBuilder::new(app, "Väggen")
        .item(&wall_open)
        .item(&wall_close)
        .separator()
        .item(&identify)
        .build()?;

    #[allow(unused_mut)]
    let mut menu = MenuBuilder::new(app);
    #[cfg(target_os = "macos")]
    {
        let app_menu = SubmenuBuilder::new(app, "Unisono - Stage")
            .about(None)
            .item(&updates)
            .separator()
            .item(&settings)
            .separator()
            .services()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .item(&quit)
            .build()?;
        menu = menu.item(&app_menu);
    }
    menu.item(&arkiv).item(&redigera).item(&vaggen).build()
}

fn on_menu<R: Runtime>(app: &AppHandle<R>, id: &str) {
    match id {
        "settings" => open_settings(app),
        "updates" => open_update(app),
        "reload" => {
            if let Some(w) = app.get_webview_window(MAIN) {
                let _ = w.reload();
            }
        }
        "fullscreen" => {
            if let Some(w) = app.get_webview_window(MAIN) {
                let on = w.is_fullscreen().unwrap_or(false);
                let _ = w.set_fullscreen(!on);
            }
        }
        "quit" => app.exit(0),
        "wall_open" => {
            if let Err(e) = open_wall(app) {
                eprintln!("{e}");
                open_settings(app);
            }
        }
        "wall_close" => close_wall(app),
        "identify" => identify(app),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Start
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Bara ett program åt gången: startar man igen visas det som redan är öppet.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window(MAIN) {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            connect,
            list_monitors,
            identify_monitors,
            wall_open,
            show_settings,
            engine_available,
            retry,
            check_update,
            install_update
        ])
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .setup(|app| {
            let handle = app.handle().clone();
            let settings = load_settings(&handle);
            #[cfg(target_os = "macos")]
            move_old_autostart(&handle, settings.start_with_computer);
            let allowed = Arc::new(Mutex::new(None::<String>));
            app.manage(AppState {
                settings: Mutex::new(settings.clone()),
                allowed_origin: allowed.clone(),
                wall_label: Mutex::new(None),
                counter: AtomicU32::new(0),
                started_wall: std::sync::atomic::AtomicBool::new(false),
                wall_on: Mutex::new(None),
                wall_lost: std::sync::atomic::AtomicBool::new(false),
                wall_returned: Mutex::new(None),
            });
            watch_monitors(app.handle());
            app.manage(engine::Engine::new());

            let local = settings.local_active();
            let start = if local { None } else { settings.active_connection().and_then(tech_url) };
            if let Some(u) = &start {
                *allowed.lock().unwrap() = Some(origin_of(u));
            }
            let first_url = match &start {
                Some(u) => WebviewUrl::External(u.clone()),
                None if local => WebviewUrl::App(STARTING_PAGE.into()),
                None => WebviewUrl::App(format!("{SETTINGS_PAGE}?forsta=1").into()),
            };
            let title = match settings.active_connection() {
                Some(c) if !local => format!("Unisono - Stage – {}", c.name),
                _ if local => "Unisono - Stage – den här datorn".to_string(),
                _ => "Unisono - Stage – välj församling".to_string(),
            };

            let menu = build_menu(&handle)?;
            let nav_app = handle.clone();
            let nav_allowed = allowed.clone();
            let win_app = handle.clone();
            let win_allowed = allowed.clone();

            #[allow(unused_mut)]
            let mut builder = WebviewWindowBuilder::new(app, MAIN, first_url)
                .title(title)
                // Annars fångar fönstret all dragning, och ordningen och biblioteket går inte att dra i.
                .disable_drag_drop_handler()
                // Samma mörkgröna färg som Teknikerläget, så att fönstret inte blinkar vitt när det laddar.
                .background_color(BG)
                .theme(Some(tauri::Theme::Dark))
                .inner_size(1400.0, 900.0)
                .min_inner_size(900.0, 600.0)
                .maximized(true)
                .fullscreen(settings.start_fullscreen)
                // Talar om för planeringsappen att den körs i programmet, så att den bara visar Teknikerläget.
                .initialization_script(concat!("window.__TEKNIKER_APP__ = '", env!("CARGO_PKG_VERSION"), "';"))
                .on_page_load(|w, payload| {
                    if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                        push_wall_status(w.app_handle());
                    }
                })
                // Huvudfönstret visar bara församlingens egen sida. Andra länkar öppnas i webbläsaren.
                .on_navigation(move |url| {
                    let scheme = url.scheme();
                    let host = url.host_str().unwrap_or("");
                    // En fil som släpps på fönstret ska aldrig ersätta Stage.
                    if scheme == "file" {
                        return false;
                    }
                    if scheme == "tauri" || host == "tauri.localhost" || scheme == "about" || scheme == "blob" || scheme == "data" {
                        return true;
                    }
                    // Logga in med Google (om församlingen använder det).
                    if host == "accounts.google.com" {
                        return true;
                    }
                    if nav_allowed.lock().unwrap().as_deref() == Some(origin_of(url).as_str()) {
                        return true;
                    }
                    let _ = nav_app.opener().open_url(url.as_str(), None::<&str>);
                    false
                })
                // Teknikerlägets knapp för projektorn gör window.open("/projektor"): öppna väggen
                // på rätt skärm i helskärm. Andra fönster öppnas i webbläsaren.
                .on_new_window(move |url, features| {
                    if url.host_str() == Some(WALL_CONTROL_HOST) {
                        wall_control(&win_app, &url);
                        return NewWindowResponse::Deny;
                    }
                    let same = win_allowed.lock().unwrap().as_deref() == Some(origin_of(&url).as_str());
                    if same && url.path().starts_with("/projektor") {
                        if let Ok(window) = build_wall(&win_app, url.clone(), Some(features)) {
                            return NewWindowResponse::Create { window };
                        }
                    }
                    let _ = win_app.opener().open_url(url.as_str(), None::<&str>);
                    NewWindowResponse::Deny
                });

            #[cfg(not(target_os = "macos"))]
            {
                let _ = menu; // ingen menyrad i fönstret – se SHORTCUTS_SCRIPT
                builder = builder.initialization_script(SHORTCUTS_SCRIPT);
            }
            #[cfg(target_os = "macos")]
            {
                app.set_menu(menu)?;
            }
            let main = builder.build()?;
            // Stängs huvudfönstret avslutas programmet, så att väggen inte blir kvar på projektorn.
            let exit_app = handle.clone();
            main.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { .. } = event {
                    exit_app.exit(0);
                }
            });

            if local {
                show_local(&handle)?;
            } else if start.is_some() && settings.open_wall_on_start {
                let _ = open_wall(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Unisono - Stage kunde inte starta")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                engine::stop(app);
            }
        });
}

// ---------------------------------------------------------------------------
// Väggens skärm: visa vilken, och upptäck om projektorn kopplas ur
// ---------------------------------------------------------------------------

/// Teknikerläget ber programmet om saker genom att öppna https://tekniker.invalid/vagg/<vad>.
/// (Sidan kommer från en server och har inget annat sätt att nå programmet.) Fönstret öppnas aldrig.
const WALL_CONTROL_HOST: &str = "tekniker.invalid";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WallStatus {
    /// Väggens fönster finns.
    open: bool,
    /// Väggen är gömd för att dess skärm försvann (eller saknades) – teknikern behöver välja skärm.
    lost: bool,
    /// Skärmen väggen visas på (None = vanligt fönster, t.ex. när datorn bara har en skärm).
    monitor: Option<MonitorInfo>,
    /// Skärmen som valts i inställningarna.
    chosen: Option<String>,
    /// En skärm som kopplades in medan väggen var gömd.
    returned: Option<MonitorInfo>,
    monitors: Vec<MonitorInfo>,
}

fn wall_status<R: Runtime>(app: &AppHandle<R>) -> WallStatus {
    let state = app.state::<AppState>();
    let monitors = monitor_infos(app);
    let open = state
        .wall_label
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|l| app.get_webview_window(l).is_some());
    let on = state.wall_on.lock().unwrap().clone();
    let returned = state.wall_returned.lock().unwrap().clone();
    let find = |k: &Option<String>| k.as_ref().and_then(|k| monitors.iter().find(|m| &m.key == k)).map(|m| MonitorInfo { key: m.key.clone(), label: m.label.clone(), primary: m.primary });
    let chosen = state.settings.lock().unwrap().wall_monitor.clone();
    let lost = open && state.wall_lost.load(Ordering::Relaxed);
    WallStatus {
        open,
        lost,
        monitor: if open { find(&on) } else { None },
        chosen,
        returned: find(&returned),
        monitors,
    }
}

/// Skickar väggens status till Teknikerläget (window.__TEKNIKER_WALL__ och händelsen "tekniker-wall").
fn push_wall_status<R: Runtime>(app: &AppHandle<R>) {
    let Some(main) = app.get_webview_window(MAIN) else { return };
    let Ok(json) = serde_json::to_string(&wall_status(app)) else { return };
    let _ = main.eval(format!(
        "window.__TEKNIKER_WALL__ = {json}; window.dispatchEvent(new CustomEvent('tekniker-wall'));"
    ));
}

/// Flyttar väggen till en skärm, i helskärm, och visar den.
fn show_wall_on<R: Runtime>(app: &AppHandle<R>, key: &str) {
    let state = app.state::<AppState>();
    let (all, _) = monitors_sorted(app);
    let Some(m) = all.iter().find(|m| monitor_key(m) == key) else { return };
    let label = state.wall_label.lock().unwrap().clone();
    if let Some(w) = label.and_then(|l| app.get_webview_window(&l)) {
        let scale = m.scale_factor();
        let _ = w.set_fullscreen(false);
        let _ = w.set_decorations(false);
        let _ = w.set_position(tauri::LogicalPosition::new(m.position().x as f64 / scale, m.position().y as f64 / scale));
        let _ = w.set_size(tauri::LogicalSize::new(m.size().width as f64 / scale, m.size().height as f64 / scale));
        let _ = w.show();
        let _ = w.set_fullscreen(true);
        *state.wall_on.lock().unwrap() = Some(key.to_string());
    }
    state.wall_lost.store(false, Ordering::Relaxed);
    *state.wall_returned.lock().unwrap() = None;
    if let Some(main) = app.get_webview_window(MAIN) {
        let _ = main.set_focus();
    }
}

/// Stage sparar en ordning som fil: visa datorns egen ruta för mapp och namn, och tala om för sidan vad som valdes
/// (null = avbröt). Själva filen skrivs av motorn, som har allt som ska med.
fn save_as<R: Runtime>(app: &AppHandle<R>, url: &Url) {
    let name: String = url
        .query_pairs()
        .find(|(k, _)| k == "namn")
        .map(|(_, v)| v.chars().filter(|c| !c.is_control() && !"<>:\"/\\|?*".contains(*c)).take(120).collect())
        .unwrap_or_default();
    let name = if name.trim().is_empty() { "Ordning.stage".to_string() } else { name };
    let Some(main) = app.get_webview_window(MAIN) else { return };
    app.dialog()
        .file()
        .set_parent(&main)
        .set_title("Spara ordningen som fil")
        .set_file_name(name)
        .add_filter("Ordning från Stage", &["stage"])
        .save_file(move |chosen| {
            let path = chosen.and_then(|p| p.into_path().ok()).map(|mut p| {
                if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("stage")) {
                    let mut n = p.file_name().unwrap_or_default().to_os_string();
                    n.push(".stage");
                    p.set_file_name(n);
                }
                p.to_string_lossy().into_owned()
            });
            let json = serde_json::to_string(&path).unwrap_or_else(|_| "null".into());
            let _ = main.eval(format!(
                "window.dispatchEvent(new CustomEvent('tekniker-spara-som', {{ detail: {{ path: {json} }} }}))"
            ));
        });
}

/// Teknikerläget: "vagg/status" (skicka status) eller "vagg/valj?skarm=<nyckel>" (väggen ska visas där).
fn wall_control<R: Runtime>(app: &AppHandle<R>, url: &Url) {
    match url.path() {
        "/vagg/valj" => {
            let Some(key) = url.query_pairs().find(|(k, _)| k == "skarm").map(|(_, v)| v.to_string()) else { return };
            if !monitor_infos(app).iter().any(|m| m.key == key) {
                push_wall_status(app);
                return;
            }
            {
                let state = app.state::<AppState>();
                let mut s = state.settings.lock().unwrap();
                s.wall_monitor = Some(key.clone());
                let _ = write_settings(app, &s);
            }
            show_wall_on(app, &key);
            push_wall_status(app);
        }
        // Samma kommandon som i menyn – så att Windows (som inte har någon menyrad i fönstret) kan nå dem.
        "/app/installningar" => open_settings(app),
        "/app/uppdatera" => open_update(app),
        "/app/fullskarm" => on_menu(app, "fullscreen"),
        "/app/ladda-om" => on_menu(app, "reload"),
        "/app/avsluta" => app.exit(0),
        "/app/vagg-oppna" => on_menu(app, "wall_open"),
        "/app/vagg-stang" => close_wall(app),
        "/app/identifiera" => identify(app),
        "/app/spara-som" => save_as(app, url),
        _ => push_wall_status(app),
    }
}

/// Windows och Linux: ingen menyrad i fönstret (på Mac ligger menyn i skärmens topp), så att programmet
/// ser likadant ut. Kortkommandona sköts i stället av sidan och skickas hit som kommandon.
#[cfg(not(target_os = "macos"))]
const SHORTCUTS_SCRIPT: &str = r#"
(function () {
  if (window.__TEKNIKER_KEYS__) return; window.__TEKNIKER_KEYS__ = true;
  function send(cmd) { window.open('https://tekniker.invalid/app/' + cmd); }
  document.addEventListener('keydown', function (e) {
    var k = (e.key || '').toLowerCase(), cmd = null;
    if (e.ctrlKey && !e.altKey && k === ',') cmd = 'installningar';
    else if (k === 'f11') cmd = 'fullskarm';
    else if (e.ctrlKey && e.shiftKey && k === 'p') cmd = 'vagg-oppna';
    else if (e.ctrlKey && !e.shiftKey && k === 'q') cmd = 'avsluta';
    else if ((e.ctrlKey && !e.shiftKey && k === 'r') || k === 'f5') cmd = 'ladda-om';
    if (cmd) { e.preventDefault(); e.stopPropagation(); send(cmd); }
  }, true);
})();
"#;

/// Tittar efter skärmar som kopplas in och ur. Försvinner väggens skärm göms väggen direkt – annars
/// flyttar datorn den till teknikerns skärm, i helskärm, ovanpå Teknikerläget.
fn watch_monitors<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut last: Vec<String> = monitor_infos(&app).into_iter().map(|m| m.key).collect();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let now: Vec<String> = monitor_infos(&app).into_iter().map(|m| m.key).collect();
            if now == last {
                continue;
            }
            let added: Vec<String> = now.iter().filter(|k| !last.contains(k)).cloned().collect();
            last = now.clone();
            let state = app.state::<AppState>();
            let label = state.wall_label.lock().unwrap().clone();
            let wall = label.and_then(|l| app.get_webview_window(&l));
            let on = state.wall_on.lock().unwrap().clone();
            if let (Some(w), Some(key)) = (&wall, &on) {
                if !now.contains(key) {
                    // Projektorn kopplades ur.
                    let _ = w.set_fullscreen(false);
                    let _ = w.hide();
                    *state.wall_on.lock().unwrap() = None;
                    state.wall_lost.store(true, Ordering::Relaxed);
                    if let Some(main) = app.get_webview_window(MAIN) {
                        let _ = main.set_focus();
                    }
                }
            }
            if wall.is_some() && state.wall_lost.load(Ordering::Relaxed) {
                let (_, primary) = monitors_sorted(&app);
                let (all, _) = monitors_sorted(&app);
                let back = added.into_iter().find(|k| {
                    all.iter().any(|m| &monitor_key(m) == k && !primary.as_ref().is_some_and(|p| same_monitor(m, p)))
                });
                if back.is_some() {
                    *state.wall_returned.lock().unwrap() = back;
                }
            }
            push_wall_status(&app);
        }
    });
}
