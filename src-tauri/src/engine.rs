//! Den inbyggda motorn: planeringsappens server, som följer med programmet och körs på den här datorn.
//!
//! Med motorn fungerar Teknikerläget utan internet och utan konto ("Den här datorn"). Den kan köras
//! fristående eller kopplas till församlingens planeringsapp (det görs på sidan Koppling i programmet).
//! Servern lyssnar bara på 127.0.0.1, och man loggar in med en hemlig starttoken som skapas vid varje start.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, Runtime};

pub struct Engine {
    child: Mutex<Option<Child>>,
    port: Mutex<Option<u16>>,
    token: String,
    /// Bara en start åt gången.
    starting: Mutex<()>,
}

impl Engine {
    pub fn new() -> Self {
        let mut buf = [0u8; 32];
        getrandom::getrandom(&mut buf).expect("slumptal");
        Engine {
            child: Mutex::new(None),
            port: Mutex::new(None),
            token: buf.iter().map(|b| format!("{b:02x}")).collect(),
            starting: Mutex::new(()),
        }
    }
}

/// Adressen till motorn, t.ex. http://127.0.0.1:53211. None om den inte är startad.
pub fn base_url<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    app.state::<Engine>().port.lock().unwrap().map(|p| format!("http://127.0.0.1:{p}"))
}

/// Länken som loggar in i motorn och går vidare till `to` (t.ex. /teknik).
pub fn start_url<R: Runtime>(app: &AppHandle<R>, to: &str) -> Option<String> {
    let base = base_url(app)?;
    let token = &app.state::<Engine>().token;
    Some(format!("{base}/api/local/start?token={token}&to={to}"))
}

fn exe_path() -> Result<PathBuf, String> {
    let dir = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .ok_or("Hittar inte programmets mapp.")?
        .to_path_buf();
    Ok(dir.join(if cfg!(windows) { "motor.exe" } else { "motor" }))
}

/// Följer motorn med i den här versionen av programmet?
pub fn available() -> bool {
    exe_path().map(|p| p.exists()).unwrap_or(false)
}

fn free_port() -> Result<u16, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Hittar ingen ledig port: {e}"))?;
    Ok(l.local_addr().map_err(|e| e.to_string())?.port())
}

fn healthy(port: u16) -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    if s
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 16];
    matches!(s.read(&mut buf), Ok(n) if n >= 12 && &buf[..12] == b"HTTP/1.1 200")
}

fn log_tail(path: &PathBuf) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().rev().take(6).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

/// Startar motorn om den inte redan körs och väntar tills den svarar. Returnerar porten.
pub fn ensure_started<R: Runtime>(app: &AppHandle<R>) -> Result<u16, String> {
    let engine = app.state::<Engine>();
    let _guard = engine.starting.lock().unwrap();
    {
        let mut child = engine.child.lock().unwrap();
        if let (Some(c), Some(p)) = (child.as_mut(), *engine.port.lock().unwrap()) {
            if matches!(c.try_wait(), Ok(None)) {
                return Ok(p);
            }
        }
        *child = None;
    }

    let exe = exe_path()?;
    if !exe.exists() {
        return Err("Den här versionen av programmet saknar den inbyggda motorn. Välj en församling på nätet under Inställningar i stället.".into());
    }
    let web = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?
        .join("motor-web");
    let data = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("motor-data");
    std::fs::create_dir_all(&data).map_err(|e| format!("Kunde inte skapa datamappen: {e}"))?;
    let log_path = data.join("motor.log");
    let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let port = free_port()?;

    let mut cmd = Command::new(&exe);
    cmd.arg("--contentRoot")
        .arg(&web)
        .arg("--webroot")
        .arg(&web)
        .current_dir(&data)
        .env("Mode", "Local")
        .env("Local__Token", &engine.token)
        .env("Local__ParentPid", std::process::id().to_string())
        .env("DataDirectory", &data)
        .env("Urls", format!("http://127.0.0.1:{port}"))
        .env("TimeZone", "Europe/Stockholm")
        .env("ASPNETCORE_ENVIRONMENT", "Production")
        .env("Logging__LogLevel__Default", "Warning")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // inget konsolfönster
    }
    let mut child = cmd.spawn().map_err(|e| format!("Kunde inte starta motorn: {e}"))?;

    let started = Instant::now();
    loop {
        if healthy(port) {
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("Motorn stängdes direkt ({status}).\n{}", log_tail(&log_path)));
        }
        if started.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            return Err("Motorn svarade inte inom 90 sekunder. Starta om programmet.".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    *engine.child.lock().unwrap() = Some(child);
    *engine.port.lock().unwrap() = Some(port);
    Ok(port)
}

/// Stänger motorn när programmet avslutas.
pub fn stop<R: Runtime>(app: &AppHandle<R>) {
    if let Some(engine) = app.try_state::<Engine>() {
        if let Some(mut c) = engine.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        *engine.port.lock().unwrap() = None;
    }
}
