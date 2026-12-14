//! The Export Game window.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Instant;

use glam::Vec4;
use mobius_game_engine::Rect;

use super::{can_make_installer, game_name, start, Job, Message, Platform};
use crate::editor::Editor;
use crate::panels::dialog;
use crate::project::{pick_folder, ProjectSettings};
use crate::scripting::Level;
use crate::ui::{id, theme, Ui, ROW};

pub struct ExportWindow {
    platform: Platform,
    folder: String,
    checks: Vec<Result<String, String>>,
    job: Option<Receiver<Message>>,
    started: Instant,
    lines: Vec<String>,
    result: Option<Result<PathBuf, String>>,
    picking: Option<Receiver<Option<PathBuf>>>,
    /// For Windows: make an installer too.
    installer: bool,
}

impl Default for ExportWindow {
    fn default() -> Self {
        Self {
            platform: Platform::host().unwrap_or(Platform::Windows),
            folder: String::new(),
            checks: Vec::new(),
            job: None,
            started: Instant::now(),
            lines: Vec::new(),
            result: None,
            picking: None,
            installer: true,
        }
    }
}

impl ExportWindow {
    pub fn show(&mut self, project: &Path, settings: &ProjectSettings) {
        if self.job.is_none() {
            self.result = None;
            self.lines.clear();
        }
        self.platform = settings.export_platform.as_deref().and_then(Platform::named).or(Platform::host()).unwrap_or(Platform::Windows);
        self.folder = if settings.export_folder.trim().is_empty() {
            project.join("build").to_string_lossy().into_owned()
        } else {
            settings.export_folder.clone()
        };
        self.checks = Platform::ALL.iter().map(|p| p.check()).collect();
    }

    /// Picks up messages from an export running in the background.
    fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        let job = self.job.as_ref()?;
        let mut finished = None;
        while let Ok(message) = job.try_recv() {
            match message {
                Message::Line(line) => self.lines.push(line),
                Message::Done(result) => finished = Some(result),
            }
        }
        if let Some(result) = &finished {
            self.job = None;
            self.result = Some(result.clone());
        }
        finished
    }
}

pub fn window(ed: &mut Editor, ui: &mut Ui) {
    if let Some(result) = ed.export.poll() {
        match result {
            Ok(path) => ed.log(Level::Info, format!("Exported {}", path.display())),
            Err(e) => ed.log(Level::Error, format!("Export failed: {e}")),
        }
    }
    let x = &mut ed.export;
    if let Some(picking) = &x.picking {
        if let Ok(answer) = picking.try_recv() {
            if let Some(path) = answer {
                x.folder = path.to_string_lossy().into_owned();
            }
            x.picking = None;
        }
    }

    let (body, closed) = dialog(ui, "Export Game", 560.0, 620.0);
    if closed {
        ed.window = None;
    }

    let cx = body.x + 14.0;
    let cw = body.w - 28.0;
    let mut y = body.y + 10.0;
    let busy = x.job.is_some();

    ui.label(Rect::new(cx, y, cw, ROW), theme::TEXT_DIM, "Platform");
    y += ROW + 2.0;
    let half = (cw - 8.0) / 2.0;
    for (i, platform) in Platform::ALL.into_iter().enumerate() {
        let b = Rect::new(cx + (i % 2) as f32 * (half + 8.0), y + (i / 2) as f32 * 58.0, half, 50.0);
        let check = x.checks.get(i).cloned().unwrap_or(Err(String::new()));
        let on = x.platform == platform;
        if ui.toggle(id(("export-platform", i)), Rect::new(b.x, b.y, b.w, 28.0), platform.label(), on) && !busy {
            x.platform = platform;
        }
        let (color, text) = match &check {
            Ok(t) => (theme::TEXT_DIM, t.as_str()),
            Err(t) => (theme::RED, t.as_str()),
        };
        ui.label(Rect::new(b.x + 4.0, b.y + 30.0, b.w - 8.0, 20.0), color, text);
    }
    y += Platform::ALL.len().div_ceil(2) as f32 * 58.0 + 8.0;

    ui.label(Rect::new(cx, y, cw, ROW), theme::TEXT_DIM, "Put it in");
    y += ROW + 2.0;
    let (field, choose) = Rect::new(cx, y, cw, ROW + 4.0).cut_left(cw - 100.0);
    ui.text_field(id("export-folder"), field, &mut x.folder);
    if ui.button(id("export-choose"), Rect::new(choose.x + 6.0, choose.y, choose.w - 6.0, choose.h), "Choose...") && x.picking.is_none() {
        x.picking = Some(pick_folder("Where should the exported game go?"));
    }
    y += ROW + 10.0;
    let name = game_name(&ed.settings.name, &ed.project);
    let made = if x.platform.is_mac() {
        format!("{name}.app")
    } else if x.platform == Platform::Web {
        format!("{name}{}index.html (put the folder on any web host)", std::path::MAIN_SEPARATOR)
    } else {
        format!("{name}{}", std::path::MAIN_SEPARATOR)
    };
    ui.label(Rect::new(cx, y, cw, ROW), theme::TEXT_DIM, &format!("Makes {made} in that folder."));
    y += ROW + 10.0;
    if x.platform == Platform::Windows {
        let can = can_make_installer();
        let mut on = x.installer && can;
        if ui.checkbox(id("export-installer"), Rect::new(cx, y, ROW, ROW), &mut on) && can && !busy {
            x.installer = on;
        }
        let (color, text) = if can {
            (theme::TEXT, format!("Also make {name} Setup.exe, an installer players run"))
        } else {
            (theme::RED, "An installer needs NSIS: brew install nsis".to_string())
        };
        ui.label(Rect::new(cx + ROW + 8.0, y, cw - ROW - 8.0, ROW), color, &text);
        y += ROW + 10.0;
    }

    let ready = x.checks.get(Platform::ALL.iter().position(|p| *p == x.platform).unwrap_or(0)).is_some_and(|c| c.is_ok());
    let export = Rect::new(cx, y, cw, ROW + 12.0);
    let label = if busy { format!("Exporting... {}s", x.started.elapsed().as_secs()) } else { format!("Export for {}", x.platform.label()) };
    let clicked = ui.button_colored(id("export-go"), export, &label, Some(if ready && !busy { theme::ACCENT } else { theme::BUTTON }));
    y += ROW + 22.0;

    //what's happening, newest at the bottom
    let log = Rect::new(cx, y, cw, body.y + body.h - y - 48.0);
    ui.round(log, theme::BG);
    let fit = ((log.h - 8.0) / 20.0).max(0.0) as usize;
    let mut lines: Vec<(Vec4, String)> = x.lines.iter().map(|l| (theme::TEXT_DIM, l.clone())).collect();
    match &x.result {
        Some(Ok(path)) => lines.push((theme::GREEN, format!("Done: {}", path.display()))),
        Some(Err(e)) => lines.extend(e.lines().map(|l| (theme::RED, l.to_string()))),
        None => {}
    }
    ui.clip(Some(log));
    for (i, (color, line)) in lines.iter().skip(lines.len().saturating_sub(fit)).enumerate() {
        ui.label(Rect::new(log.x + 8.0, log.y + 4.0 + i as f32 * 20.0, log.w - 16.0, 20.0), *color, line);
    }
    ui.clip(None);
    let bottom = Rect::new(cx, body.y + body.h - 38.0, 170.0, ROW + 4.0);
    if let Some(Ok(path)) = &x.result {
        if ui.button(id("export-reveal"), bottom, "Show in Finder") {
            crate::browser::reveal(path);
        }
        //a web game has to come from a web server (browsers won't load .wasm from a file)
        if path.join("index.html").is_file() {
            let play = Rect::new(bottom.x + bottom.w + 8.0, bottom.y, 170.0, bottom.h);
            if ui.button(id("export-play-web"), play, "Play in Browser") {
                match serve(path) {
                    Ok(url) => {
                        let _ = crate::files::open_with_system(Path::new(&url));
                    }
                    Err(e) => x.lines.push(format!("Couldn't start the web server: {e}")),
                }
            }
        }
    }

    if clicked && ready && !busy {
        let (platform, folder) = (x.platform, x.folder.trim().to_string());
        ed.settings.export_folder = folder.clone();
        ed.settings.export_platform = Some(format!("{platform:?}"));
        ed.save_settings();
        ed.save_now();
        ed.refresh_files();
        let start_scene = Some(ed.settings.start_scene.clone()).filter(|s| ed.project.join(s).is_file());
        let job = Job {
            platform,
            folder: ed.project.join(folder),
            project: ed.project.clone(),
            files: ed.files.clone(),
            name,
            start_scene: start_scene.unwrap_or_else(|| ed.relative(&ed.scene_path)),
            installer: ed.export.installer && can_make_installer(),
        };
        let x = &mut ed.export;
        x.lines.clear();
        x.result = None;
        x.started = Instant::now();
        x.job = Some(start(job));
    }
}

/// Serves `folder` on this computer so a browser can play the web game; gives back its address.
/// The server stays up while the editor runs.
fn serve(folder: &Path) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let root = folder.to_path_buf();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut request = String::new();
                if BufReader::new(&stream).read_line(&mut request).is_err() {
                    return;
                }
                let path = request.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                let path = if path == "/" { "/index.html".to_string() } else { path };
                //only files inside the folder
                let file = root.join(path.trim_start_matches('/'));
                let inside = std::fs::canonicalize(&file).map(|f| f.starts_with(std::fs::canonicalize(&root).unwrap_or_default())).unwrap_or(false);
                let (status, body) = match std::fs::read(&file) {
                    Ok(body) if inside => ("200 OK", body),
                    _ => ("404 Not Found", b"Not found".to_vec()),
                };
                let kind = match file.extension().and_then(|e| e.to_str()) {
                    Some("html") => "text/html; charset=utf-8",
                    Some("js") => "text/javascript",
                    Some("wasm") => "application/wasm",
                    _ => "application/octet-stream",
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            });
        }
    });
    Ok(format!("http://127.0.0.1:{port}/"))
}

