//! The window a game opens to sell something (its scripts offered it, see `shop`). Paying is on
//! Stripe's own page, in the player's browser; meanwhile this asks the hub how it's going.

use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use glam::Vec4;
use serde_json::{json, Value};
use mobius_game_engine::Rect;

use crate::online::{self, Login};
use crate::scripting::World;
use crate::shop::dollars;
use crate::ui::{id, theme, Ui, ROW};

#[derive(Default)]
enum Step {
    #[default]
    Asking,
    /// The hub is making the page to pay on.
    Starting(Receiver<Result<Value, String>>),
    /// The player is paying; asked again every few seconds.
    Paying { purchase: String, url: String, asked: Instant, answer: Option<Receiver<Result<Value, String>>> },
    Bought,
    Failed(String),
}

#[derive(Default)]
pub struct Store {
    /// What's offered: to whom (UserId), and what.
    offer: Option<(u64, u64)>,
    step: Step,
    /// Who it's a present for, as typed.
    to: String,
    sign_in: SignIn,
}

impl Store {
    pub fn open(&self) -> bool {
        self.offer.is_some()
    }

    pub fn close(&mut self, world: &mut World) {
        if let Some((user, product)) = self.offer.take() {
            world.shop.closed(user, product, matches!(self.step, Step::Bought));
        }
        self.step = Step::Asking;
        self.to.clear();
    }

    /// Shows what scripts offer, one thing at a time, over the game in `view`.
    pub fn show(&mut self, ui: &mut Ui, view: Rect, world: &mut World) {
        if self.offer.is_none() && !world.shop.offers.is_empty() {
            self.offer = Some(world.shop.offers.remove(0));
        }
        let Some((user, product)) = self.offer else { return };
        self.listen();
        let item = world.shop.product(product).cloned();
        let owned = self.to.trim().is_empty() && item.as_ref().is_some_and(|p| p.pass) && world.shop.owned.contains(&(user, product)) && !matches!(self.step, Step::Bought);

        ui.rect(view, Vec4::new(0.0, 0.0, 0.0, 0.55));
        let login = world.shop.hub.as_ref().and_then(|(hub, _)| Login::saved().filter(|l| l.hub == *hub));
        let asks_in = login.is_none() && world.shop.hub.is_some() && item.is_some() && !world.shop.pretend;
        let h = if asks_in { 350.0 } else { 250.0 };
        let r = Rect::new(view.x + (view.w - 440.0) / 2.0, view.y + (view.h - h) / 2.0, 440.0, h);
        ui.round(r, theme::PANEL);
        ui.round_outline(r, theme::BORDER);
        let line = |i: f32| Rect::new(r.x + 24.0, r.y + 18.0 + i * (ROW + 2.0), r.w - 48.0, ROW);
        let Some(item) = item else {
            ui.label(line(0.0), theme::TEXT, "This game offered something that isn't in its shop.");
            return self.finish(ui, r, world, "Close");
        };
        ui.label(line(0.0), theme::TEXT, if item.name.is_empty() { "(no name)" } else { &item.name });
        ui.label(line(1.0), theme::TEXT_DIM, &item.description);
        ui.label(line(2.2), theme::GREEN, &if world.shop.pretend { format!("{} (a test: nothing is paid)", dollars(item.price())) } else { dollars(item.price()) });
        if item.days > 0 {
            ui.label(Rect::new(r.x + 130.0, line(2.2).y, r.w - 154.0, ROW), theme::TEXT_DIM, &format!("for {} days; it doesn't renew by itself", item.days));
        }
        let says = |ui: &mut Ui, color, text: &str| ui.label(line(3.4), color, text);

        match &self.step {
            Step::Bought => {
                says(ui, theme::GREEN, "It's yours. Thank you!");
                self.finish(ui, r, world, "OK")
            }
            Step::Failed(why) => {
                says(ui, theme::RED, why);
                ui.tooltip(line(3.4), why);
                self.finish(ui, r, world, "Close")
            }
            _ if owned => {
                says(ui, theme::TEXT, "You already own this.");
                self.present(ui, line(4.5));
                self.finish(ui, r, world, "Close")
            }
            _ if !item.on_sale => {
                says(ui, theme::TEXT, "This isn't for sale.");
                self.finish(ui, r, world, "Close")
            }
            Step::Starting(_) => {
                says(ui, theme::TEXT_DIM, "Getting the payment page ready...");
                self.finish(ui, r, world, "Cancel")
            }
            Step::Paying { url, .. } => {
                says(ui, theme::TEXT, "Pay on the page in your browser, then come back here.");
                let again = Rect::new(r.x + 24.0, r.y + r.h - 54.0, 190.0, 34.0);
                if ui.button(id("store-again"), again, "Open the page again") && let Err(e) = open_page(url) {
                    self.step = Step::Failed(e);
                }
                self.finish(ui, r, world, "Cancel")
            }
            Step::Asking if world.shop.pretend => {
                if self.buy_button(ui, r, "Buy (test)") {
                    self.step = Step::Bought;
                }
                self.finish(ui, r, world, "Cancel")
            }
            Step::Asking => {
                let Some((_, game)) = world.shop.hub.clone() else {
                    says(ui, theme::TEXT, "Things can only be bought while playing online.");
                    return self.finish(ui, r, world, "Close");
                };
                let Some(login) = login else {
                    says(ui, theme::TEXT, "Sign in to buy (the game starts again as you):");
                    let hub = world.shop.hub.as_ref().map(|(hub, _)| hub.clone()).unwrap_or_default();
                    self.sign_in.show(ui, Rect::new(r.x + 24.0, line(4.5).y, r.w - 48.0, 130.0), &hub);
                    return self.finish(ui, r, world, "Cancel");
                };
                self.present(ui, line(4.5));
                if self.buy_button(ui, r, "Buy") {
                    let path = format!("games/{}/buy", crate::transport::percent_encode(&game));
                    self.step = Step::Starting(online::ask_later(&login, "POST", &path, json!({ "product": product, "to": self.to.trim() })));
                }
                self.finish(ui, r, world, "Cancel")
            }
        }
    }

    /// Who it's for: someone else, when there's a name.
    fn present(&mut self, ui: &mut Ui, r: Rect) {
        ui.label(Rect::new(r.x, r.y, 150.0, 26.0), theme::TEXT_DIM, "A present for (a name):");
        ui.text_field(id("store-to"), Rect::new(r.x + 156.0, r.y, r.w - 156.0, 26.0), &mut self.to);
    }

    fn buy_button(&mut self, ui: &mut Ui, r: Rect, name: &str) -> bool {
        ui.button_colored(id("store-buy"), Rect::new(r.x + 24.0, r.y + r.h - 54.0, 190.0, 34.0), name, Some(theme::ACCENT))
    }

    /// The button that closes it.
    fn finish(&mut self, ui: &mut Ui, r: Rect, world: &mut World, name: &str) {
        if ui.button(id("store-close"), Rect::new(r.x + r.w - 214.0, r.y + r.h - 54.0, 190.0, 34.0), name) {
            self.close(world);
        }
    }

    /// Takes in what the hub answered, and asks it again.
    fn listen(&mut self) {
        match &mut self.step {
            Step::Starting(answer) => match answer.try_recv() {
                Ok(Ok(v)) => {
                    let (purchase, url) = (v["purchase"].as_str().unwrap_or_default().to_string(), v["url"].as_str().unwrap_or_default().to_string());
                    self.step = match open_page(&url) {
                        Ok(()) => Step::Paying { purchase, url, asked: Instant::now(), answer: None },
                        Err(e) => Step::Failed(e),
                    };
                }
                Ok(Err(e)) => self.step = Step::Failed(e),
                Err(_) => {}
            },
            Step::Paying { purchase, asked, answer, .. } => {
                match answer.as_ref().and_then(|a| a.try_recv().ok()) {
                    Some(Ok(v)) => match v["state"].as_str().unwrap_or_default() {
                        "open" => *answer = None,
                        "paid" => return self.step = Step::Bought,
                        "expired" => return self.step = Step::Failed("Nothing was paid in time, so it was cancelled.".into()),
                        _ => return self.step = Step::Failed("This payment was given back.".into()),
                    },
                    //(no connection for a moment: what was paid isn't lost, so keep asking)
                    Some(Err(_)) => *answer = None,
                    None => {}
                }
                if answer.is_none() && asked.elapsed() > Duration::from_secs(3) && let Some(login) = Login::saved() {
                    *asked = Instant::now();
                    *answer = Some(online::ask_later(&login, "GET", &format!("purchases/{purchase}"), Value::Null));
                }
            }
            _ => {}
        }
    }
}

/// Signing in to the hub from inside a game.
#[derive(Default)]
struct SignIn {
    name: String,
    password: String,
    invite: String,
    needs_invite: bool,
    job: Option<Receiver<Result<Login, String>>>,
    problem: String,
}

impl SignIn {
    fn show(&mut self, ui: &mut Ui, r: Rect, hub: &str) {
        match self.job.as_ref().and_then(|j| j.try_recv().ok()) {
            Some(Ok(login)) => match again(&login) {
                Ok(()) => return ui.e.quit(),
                Err(e) => (self.job, self.problem) = (None, e),
            },
            Some(Err(e)) => {
                self.needs_invite |= e.contains("invite code");
                (self.job, self.problem) = (None, e);
            }
            None => {}
        }
        let half = (r.w - 8.0) / 2.0;
        let (names, r) = r.cut_top(ROW);
        ui.label(names, theme::TEXT_DIM, "Name");
        ui.label(Rect::new(names.x + half + 8.0, names.y, half, names.h), theme::TEXT_DIM, "Password (8 or more letters)");
        let field = |i: f32, row: f32| Rect::new(r.x + (half + 8.0) * i, r.y + row * 34.0, half, 28.0);
        ui.text_field(id("store-name"), field(0.0, 0.0), &mut self.name);
        ui.password_field(id("store-password"), field(1.0, 0.0), &mut self.password);
        if self.needs_invite {
            ui.text_field(id("store-invite"), Rect::new(r.x, r.y + 68.0, r.w, 28.0), &mut self.invite);
            ui.tooltip(Rect::new(r.x, r.y + 68.0, r.w, 28.0), "Invite code");
        } else {
            ui.label(Rect::new(r.x, r.y + 68.0, r.w, 28.0), theme::RED, &self.problem);
        }
        let signup = ui.button(id("store-sign-up"), field(1.0, 1.0), "Create account");
        let signin = ui.button_colored(id("store-sign-in"), field(0.0, 1.0), "Sign in", Some(theme::ACCENT));
        if (signin || signup) && self.job.is_none() {
            let (send, receive) = channel();
            let (hub, name, password, invite) = (hub.to_string(), self.name.trim().to_string(), std::mem::take(&mut self.password), self.invite.clone());
            std::thread::spawn(move || send.send(online::sign_in(&hub, &name, &password, signup, &invite)));
            self.job = Some(receive);
        }
    }
}

/// Starts this game again, as whoever just signed in.
fn again(login: &Login) -> Result<(), String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let started = std::process::Command::new(program).args(std::env::args_os().skip(1)).env("MOBIUS_NAME", &login.name).spawn();
    started.map(drop).map_err(|e| format!("Signed in, but the game couldn't start again ({e}): open it again yourself"))
}

/// Opens a page in the player's browser. Only a secure one: the address comes from the hub.
pub fn open_page(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") || url.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"') {
        return Err("The hub gave a page that isn't safe to open".into());
    }
    let (program, first) = if cfg!(target_os = "macos") {
        ("open", None)
    } else if cfg!(target_os = "windows") {
        ("rundll32", Some("url.dll,FileProtocolHandler"))
    } else {
        ("xdg-open", None)
    };
    std::process::Command::new(program).args(first).arg(url).spawn().map(drop).map_err(|e| format!("Couldn't open the page ({e}): open {url} yourself"))
}
