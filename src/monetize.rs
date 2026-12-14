//! The editor's Shop window: what the game sells and for how much, bringing game passes and
//! developer products in from Roblox, and setting up being paid. (What happens when someone buys:
//! `shop`, `store` and, on the hub, `payments`.)

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use serde_json::{json, Value};
use mobius_game_engine::Rect;

use crate::editor::Editor;
use crate::online;
use crate::panels::dialog;
use crate::scene::Scene;
use crate::scripting::Level;
use crate::shop::{self, dollars, earned_on_roblox, Product};
use crate::ui::{id, theme, Ui, ROW};

/// How many numbers found in scripts are looked up on Roblox at most.
const MOST_LOOKUPS: usize = 120;

#[derive(Default)]
pub struct Monetize {
    pub products: Vec<Product>,
    /// The Roblox game to bring things from, as typed.
    link: String,
    finding: Option<Receiver<Result<Vec<Product>, String>>>,
    /// Whether the developer can be paid and what they've sold, as the hub says.
    payouts: Option<Result<Value, String>>,
    asking: Option<Receiver<Result<Value, String>>>,
    status: String,
}

impl Monetize {
    pub fn open(project: &Path) -> Monetize {
        Monetize { products: shop::load(project), ..Default::default() }
    }

    /// Finds what an imported place sells, on a thread (the answer comes in `poll`).
    pub fn find(&mut self, project: &Path, scene: &Scene) {
        let known: Vec<u64> = self.products.iter().map(|p| p.id).collect();
        let mut numbers = mentioned(project, scene);
        numbers.retain(|number, _| !known.contains(number));
        if !numbers.is_empty() && self.finding.is_none() {
            self.status = "Looking up what the place sells...".into();
            self.finding = Some(later(move || Ok(numbers.into_iter().take(MOST_LOOKUPS).filter_map(|(id, pass)| look_up(id, pass)).collect())));
        }
    }

    /// Takes in what was found on Roblox: the new ones, and the prices of the rest. What to say.
    fn take(&mut self, found: Vec<Product>) -> String {
        let count = found.len();
        for product in found {
            match self.products.iter_mut().find(|p| p.id == product.id) {
                Some(known) if known.robux.is_some() => *known = product,
                Some(_) => {}
                None => self.products.push(product),
            }
        }
        format!("Found {count} game passes and products on Roblox, priced so you earn what you do there")
    }
}

fn later<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (send, receive) = channel();
    std::thread::spawn(move || send.send(work()));
    receive
}

impl Editor {
    pub fn poll_shop(&mut self) {
        let m = &mut self.monetize;
        if let Some(answer) = m.asking.as_ref().and_then(|a| a.try_recv().ok()) {
            m.asking = None;
            //(a page to set up being paid, or how it stands)
            match answer.as_ref().ok().and_then(|v| v["url"].as_str()) {
                Some(url) => {
                    m.status = crate::store::open_page(url).err().unwrap_or_else(|| "Finish setting up on the page in your browser, then press Check again".into());
                }
                None => m.payouts = Some(answer),
            }
        }
        let Some(found) = m.finding.as_ref().and_then(|f| f.try_recv().ok()) else { return };
        m.finding = None;
        match found {
            Ok(found) if found.is_empty() => m.status = "Found nothing for sale on Roblox".into(),
            Ok(found) => {
                m.status = m.take(found);
                let said = m.status.clone();
                self.save_shop();
                self.log(Level::Info, format!("{said} (File > Shop)"));
            }
            Err(e) => m.status = e,
        }
    }

    fn save_shop(&mut self) {
        if let Err(e) = shop::save(&self.project, &self.monetize.products) {
            self.log(Level::Error, e);
        }
    }
}

// ---- Roblox ----

/// Numbers in a place's scripts and values that could be passes or products it sells, and
/// whether each looks more like a pass.
fn mentioned(project: &Path, scene: &Scene) -> BTreeMap<u64, bool> {
    let mut found = BTreeMap::new();
    let mut look = |text: &str, pass: bool| {
        for (at, word) in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '/' && c != '=').map(|w| (w.trim_start_matches('='), w)) {
            //(not an asset's: "rbxassetid://1", "?id=1")
            if at.len() >= 6 && !word.contains('/') && !word.contains("id=") && let Ok(number) = at.parse::<u64>() {
                found.entry(number).or_insert(pass);
            }
        }
    };
    let mut scripts: Vec<&String> = scene.entities.iter().filter_map(|e| e.roblox.as_ref()?.source.as_ref()).collect();
    scripts.sort();
    scripts.dedup();
    for script in scripts {
        let Ok(code) = std::fs::read_to_string(project.join(script)) else { continue };
        let code = code.to_lowercase();
        let about_shop = ["marketplaceservice", "gamepass", "devproduct", "productid", "developerproduct"].iter().any(|w| code.contains(w));
        for line in code.lines() {
            let pass = line.contains("pass");
            if about_shop || pass || line.contains("product") {
                look(line, pass || (!line.contains("product") && code.contains("gamepass")));
            }
        }
    }
    for e in &scene.entities {
        let name = e.name.to_lowercase();
        if (name.contains("pass") || name.contains("product")) && let Some(value) = e.roblox.as_ref().and_then(|r| r.props.get("Value")) {
            look(&value.to_string().replace(".0", ""), name.contains("pass"));
        }
    }
    found
}

/// What Roblox's public pages say; None: there's nothing there.
fn ask(url: &str) -> Result<Option<Value>, String> {
    for wait in [0, 2, 5] {
        std::thread::sleep(Duration::from_secs(wait));
        let (status, body) = crate::transport::http("GET", url, &[], &[], Duration::from_secs(20))?;
        match status {
            200 => return Ok(serde_json::from_slice(&body).ok()),
            429 => continue,
            _ => return Ok(None),
        }
    }
    Err("Roblox is busy; try again in a minute".into())
}

fn product(id: u64, pass: bool, name: &Value, description: &Value, robux: Option<u64>, on_sale: bool) -> Product {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    Product { id, pass, name: text(name), description: text(description), robux, earns: earned_on_roblox(robux.unwrap_or(0)), on_sale: on_sale && robux.is_some(), ..Default::default() }
}

/// A pass or product by its number; `pass`: which to try first.
fn look_up(id: u64, pass: bool) -> Option<Product> {
    let one = |pass: bool| {
        let url = if pass { format!("https://apis.roblox.com/game-passes/v1/game-passes/{id}/product-info") } else { format!("https://apis.roblox.com/developer-products/v1/developer-products/{id}/details") };
        let v = ask(&url).ok()??;
        v["Name"].is_string().then(|| product(id, pass, &v["Name"], &v["Description"], v["PriceInRobux"].as_u64(), v["IsForSale"] != false))
    };
    one(pass).or_else(|| one(!pass))
}

/// Everything a Roblox game sells, from its link or place id.
fn everything(link: &str) -> Result<Vec<Product>, String> {
    let numbers = link.split(|c: char| !c.is_ascii_digit()).filter(|n| n.len() > 3);
    let place = numbers.max_by_key(|n| n.len()).ok_or("Type the game's link (roblox.com/games/...) or its place id")?;
    let universe = ask(&format!("https://apis.roblox.com/universes/v1/places/{place}/universe"))?;
    let universe = universe.and_then(|v| v["universeId"].as_u64()).ok_or("Roblox doesn't know that game")?;
    let mut found = Vec::new();
    let pages = [
        (true, format!("https://apis.roblox.com/game-passes/v1/universes/{universe}/game-passes?passView=Full&pageSize=100"), "gamePasses", "pageToken", "nextPageToken"),
        (false, format!("https://apis.roblox.com/developer-products/v2/universes/{universe}/developerproducts?limit=100"), "developerProducts", "cursor", "nextPageCursor"),
    ];
    for (pass, url, list, key, next) in pages {
        let mut page = String::new();
        for _ in 0..20 {
            let Some(v) = ask(&format!("{url}{page}"))? else { break };
            for item in v[list].as_array().into_iter().flatten() {
                let made = if pass {
                    item["id"].as_u64().map(|id| product(id, true, &item["name"], &item["displayDescription"], item["price"].as_u64(), item["isForSale"] != false))
                } else {
                    let id = item["DeveloperProductId"].as_u64().or_else(|| item["ProductId"].as_u64());
                    id.map(|id| product(id, false, &item["Name"], &item["Description"], item["PriceInRobux"].as_u64(), item["IsForSale"] != false))
                };
                found.extend(made);
            }
            match v[next].as_str().filter(|n| !n.is_empty()) {
                Some(token) => page = format!("&{key}={}", crate::transport::percent_encode(token)),
                None => break,
            }
        }
    }
    //(old ones, taken off sale)
    found.retain(|p| p.robux.is_some());
    Ok(found)
}

// ---- the window ----

pub fn window(ed: &mut Editor, ui: &mut Ui) {
    let (body, closed) = dialog(ui, "Shop", 900.0, 580.0);
    if closed {
        ed.window = None;
    }
    let login = ed.online.login.clone();
    let m = &mut ed.monetize;
    let before = m.products.clone();
    let (x, w) = (body.x + 16.0, body.w - 32.0);
    let mut y = body.y + 12.0;

    let widths = [80.0, 100.0, 180.0, 190.0, 80.0, 50.0, 90.0, 50.0, 30.0];
    let column = |i: usize, y: f32| Rect::new(x + widths[..i].iter().sum::<f32>(), y, widths[i] - 6.0, ROW + 2.0);
    for (i, name) in ["Kind", "Number", "Name", "Description", "You earn $", "% off", "Players pay", "Sold"].into_iter().enumerate() {
        ui.label(column(i, y), theme::TEXT_DIM, name);
    }
    ui.tooltip(column(1, y), "What scripts sell it by: MarketplaceService:PromptGamePassPurchase(player, number)");
    ui.tooltip(column(5, y), "A sale: how much less you earn from it for now");
    ui.tooltip(column(6, y), "What you earn, plus 20% for Mobius and the card fee (2.9% + 30 cents)");
    y += ROW + 4.0;
    let list = Rect::new(x - 6.0, y, w + 12.0, body.h - 222.0);
    let top = y;
    y -= ui.begin_scroll(id("shop-list"), list);
    let mut gone = None;
    for (n, p) in m.products.iter_mut().enumerate() {
        let at = y;
        y += ROW + 8.0;
        if at + ROW < list.y || at > list.y + list.h {
            continue;
        }
        let kinds = [(true, 0, false, "Pass"), (true, 30, false, "Month"), (true, 0, true, "To play"), (false, 0, false, "Product")];
        let kind = kinds.iter().position(|k| (k.0, k.1 > 0, k.2) == (p.pass, p.days > 0, p.entry)).unwrap_or(0);
        if ui.button(id(("shop-kind", n)), column(0, at), kinds[kind].3) {
            (p.pass, p.days, p.entry, _) = kinds[(kind + 1) % kinds.len()];
        }
        ui.tooltip(column(0, at), "Pass: bought once and kept. Month: a pass for 30 days (a subscription that never charges by itself). To play: nobody can play without it. Product: bought again and again");
        ui.label(column(1, at), theme::TEXT_DIM, &p.id.to_string());
        ui.text_field(id(("shop-name", n)), column(2, at), &mut p.name);
        ui.text_field(id(("shop-about", n)), column(3, at), &mut p.description);
        let mut earns = (p.earns / 100.0) as f32;
        if ui.number(id(("shop-earns", n)), column(4, at), &mut earns, 0.05, None) {
            (p.earns, p.robux) = ((earns.clamp(0.0, 1000.0) * 100.0).round() as f64, None);
        }
        let mut off = p.off as f32;
        if ui.number(id(("shop-off", n)), column(5, at), &mut off, 1.0, None) {
            p.off = off.clamp(0.0, 90.0) as u32;
        }
        ui.label(column(6, at), theme::GREEN, &dollars(p.price()));
        if let Some(robux) = p.robux {
            ui.tooltip(column(6, at), &format!("{robux} Robux on Roblox, which earns you {} there", dollars(p.earns.round() as u64)));
        }
        ui.checkbox(id(("shop-sale", n)), column(7, at), &mut p.on_sale);
        if ui.button(id(("shop-remove", n)), column(8, at), "x") {
            gone = Some(n);
        }
    }
    if m.products.is_empty() {
        ui.label(Rect::new(x, top, w, ROW), theme::TEXT_DIM, "Nothing yet. Add something, or bring in what your Roblox game sells.");
    }
    ui.end_scroll(id("shop-list"), list, (ROW + 8.0) * m.products.len() as f32);
    if let Some(n) = gone {
        m.products.remove(n);
    }

    //adding, and bringing in from Roblox
    y = list.y + list.h + 10.0;
    for (i, (name, pass)) in [("Add pass", true), ("Add product", false)].into_iter().enumerate() {
        if ui.button(id(name), Rect::new(x + 106.0 * i as f32, y, 100.0, 28.0), name) {
            let number = (1..).find(|n| m.products.iter().all(|p| p.id != *n)).unwrap_or(1);
            m.products.push(Product { id: number, name: format!("{} {number}", if pass { "Pass" } else { "Product" }), pass, earns: 100.0, on_sale: true, ..Default::default() });
        }
    }
    ui.search_field(id("shop-link"), Rect::new(x + 230.0, y, 400.0, 28.0), &mut m.link, "Your Roblox game's link, or its place id");
    let bring = Rect::new(x + 638.0, y, w - 638.0, 28.0);
    if ui.button_colored(id("shop-bring"), bring, "Bring in from Roblox", Some(theme::ACCENT)) && m.finding.is_none() {
        let link = m.link.clone();
        m.status = "Asking Roblox...".into();
        m.finding = Some(later(move || everything(&link)));
    }
    ui.tooltip(bring, "Every game pass and developer product, at prices that earn you what Roblox pays for them");
    y += 38.0;
    ui.label(Rect::new(x, y, w, ROW), theme::TEXT_DIM, &m.status);

    //being paid
    y += ROW + 8.0;
    ui.rect(Rect::new(x, y, w, 1.0), theme::BORDER);
    y += 10.0;
    let Some(login) = login else {
        ui.label(Rect::new(x, y, w, ROW), theme::TEXT, "To be paid, sign in to a hub (Publish) and set up payouts here. Trying out purchases in the editor is free.");
        return shop_changed(ed, before);
    };
    if m.payouts.is_none() && m.asking.is_none() {
        m.asking = Some(online::ask_later(&login, "GET", "payouts", Value::Null));
    }
    let (color, text, ready) = match &m.payouts {
        None => (theme::TEXT_DIM, "Asking the hub...".to_string(), true),
        Some(Err(e)) => (theme::RED, e.clone(), true),
        Some(Ok(v)) if v["ready"] == true => {
            let (sold, earned) = (v["sold"].as_u64().unwrap_or(0), v["earned"].as_u64().unwrap_or(0));
            (theme::GREEN, format!("Payouts are set up. Sold {sold}, and you earned {}.", dollars(earned)), true)
        }
        Some(Ok(_)) => (theme::TEXT, "Nobody can buy anything until you set up being paid, with Stripe.".into(), false),
    };
    ui.label(Rect::new(x, y, w - 280.0, 28.0), color, &text);
    if ui.button(id("shop-check"), Rect::new(x + w - 268.0, y, 110.0, 28.0), "Check again") && m.asking.is_none() {
        m.payouts = None;
    }
    let set_up = Rect::new(x + w - 150.0, y, 150.0, 28.0);
    if !ready && ui.button_colored(id("shop-payouts"), set_up, "Set up payouts", Some(theme::ACCENT)) && m.asking.is_none() {
        m.asking = Some(online::ask_later(&login, "POST", "payouts", json!({})));
    }
    ui.label(Rect::new(x, y + 32.0, w, ROW), theme::TEXT_DIM, "Publish after changing anything here. Games that ask for money any other way can't be published.");
    shop_changed(ed, before)
}

fn shop_changed(ed: &mut Editor, before: Vec<Product>) {
    if ed.monetize.products != before {
        ed.save_shop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::net::Side;
    use crate::testing::Place;

    #[test]
    fn finds_what_a_place_sells() {
        let mut place = Place::new("sells");
        place.script(Side::Server, r#"
            local shop = game:GetService("MarketplaceService")
            local VIP = 12345678 -- gamepass
            local Products = { Coins = 87654321 }
            local icon = "rbxassetid://99999999"
            local url = "http://www.roblox.com/asset/?id=88888888"
        "#);
        let value = place.add("GamepassId", "IntValue", None);
        place.set(value, "Value", json!(7654321));
        let found = mentioned(&place.project, &place.scene);
        std::fs::remove_dir_all(&place.project).unwrap();
        assert_eq!(found, BTreeMap::from([(12345678, true), (87654321, false), (7654321, true)]));

        let mut m = Monetize { products: vec![Product { id: 7, earns: 250.0, ..Default::default() }], ..Default::default() };
        let vip = product(12345678, true, &json!("VIP"), &Value::Null, Some(400), true);
        m.take(vec![vip.clone(), Product { id: 7, ..Default::default() }]);
        assert_eq!((m.products.len(), m.products[0].earns, &m.products[1]), (2, 250.0, &vip));
        assert_eq!((vip.earns.round() as u64, dollars(vip.price())), (106, "$1.77".to_string()));
    }

    /// Asks Roblox itself: `cargo test asks_roblox -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn asks_roblox() {
        let all = everything(&std::env::var("ROBLOX_GAME").unwrap()).unwrap();
        for p in &all {
            println!("{} {} {} {:?} {} {}", p.id, if p.pass { "pass" } else { "product" }, p.name, p.robux, dollars(p.price()), p.on_sale);
        }
        let first = all.iter().find(|p| p.pass).unwrap();
        assert_eq!(look_up(first.id, false).unwrap().robux, first.robux);
    }
}
