//! Keeps every payment in a hub's games going through the hub (see `payments`), where players are
//! protected and the fee is paid: finds text that asks for money some other way, and remembers
//! who tried, what players reported, and who's been suspended.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::online::{now, write_atomic};

/// Places that take money, by address.
const PLACES: [&str; 35] = [
    "paypal.me", "paypal.com", "cash.app", "venmo.com", "ko-fi.com", "buymeacoffee.com", "patreon.com", "gumroad.com", "buy.stripe.com",
    "checkout.stripe.com", "donate.stripe.com", "pay.stripe.com", "square.link", "checkout.square.site", "revolut.me", "sellix.io", "sell.app",
    "shoppy.gg", "tebex.io", "throne.com", "boosty.to", "liberapay.com", "opencollective.com", "commerce.coinbase.com", "nowpayments.io",
    "streamlabs.com/", "streamelements.com/", "donationalerts.com", "lemonsqueezy.com", "payhip.com", "fourthwall.com", "pay.google.com", "gofund.me",
    "gofundme.com", "bitcoin:",
];
/// Words that only come up when asking for money, or for someone's card.
const WORDS: [&str; 13] = [
    "paypal", "cashapp", "cash app", "venmo", "zelle", "paysafecard", "paysafe", "gift card code", "btc address", "eth address", "card number", "cvv", "onlyfans",
];
/// Tries at publishing a game that asks for money elsewhere, before its owner is suspended.
const MOST_STRIKES: usize = 5;

/// What in `text` asks for money outside the game's shop, if anything does.
pub fn outside_payment(text: &str) -> Option<String> {
    //(letters that don't show, "dot" for ".", and a script's "pay" .. "pal" don't hide it)
    let mut plain = text.to_lowercase().replace(['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}', '\u{ad}'], "");
    for (from, to) in [("\"..\"", ""), ("'..'", ""), ("\" .. \"", ""), ("' .. '", ""), ("(dot)", "."), ("[dot]", "."), (" dot ", ".")] {
        plain = plain.replace(from, to);
    }
    if let Some(place) = PLACES.iter().find(|p| plain.contains(*p)) {
        return Some(place.to_string());
    }
    let whole = |at: usize, length: usize| {
        let letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
        !letter(plain[..at].chars().next_back()) && !letter(plain[at + length..].chars().next())
    };
    let word = WORDS.iter().find(|w| plain.match_indices(*w).any(|(at, _)| whole(at, w.len())));
    word.map(|w| w.to_string()).or_else(|| plain.split(|c: char| !c.is_ascii_alphanumeric()).find(|w| is_wallet(w)).map(String::from))
}

/// A crypto wallet's address (Ethereum's, or Bitcoin's newer kind).
fn is_wallet(word: &str) -> bool {
    word.strip_prefix("0x").is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        || word.strip_prefix("bc1").is_some_and(|r| (39..=59).contains(&r.len()) && r.contains(|c: char| c.is_ascii_digit()))
}

/// The first place in a game's files that asks for money elsewhere: the file, the line, and what.
pub fn search<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Option<String> {
    files.into_iter().find_map(|(path, bytes)| {
        let text = std::str::from_utf8(bytes).ok()?;
        text.lines().enumerate().find_map(|(i, line)| outside_payment(line).map(|found| format!("\"{found}\" in {path}, line {}", i + 1)))
    })
}

/// Hides text that asks for money elsewhere, in what a running game draws. (The same texts come
/// every frame, so what was found of each is kept.)
#[derive(Default)]
pub struct Filter {
    seen: HashMap<String, bool>,
}

impl Filter {
    /// Gives back what it hid, the first time it meets it.
    pub fn hide(&mut self, text: &mut String) -> Option<String> {
        let known = self.seen.get(text.as_str()).copied();
        let bad = known.unwrap_or_else(|| outside_payment(text).is_some());
        if known.is_none() {
            if self.seen.len() > 5000 {
                self.seen.clear();
            }
            self.seen.insert(text.clone(), bad);
        }
        let was = bad.then(|| std::mem::replace(text, "[hidden]".into()));
        was.filter(|_| known.is_none())
    }
}

// ---- the hub's records ----

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub id: u64,
    pub at: u64,
    pub from: String,
    pub game: String,
    /// The player it's about; empty: the game itself.
    pub player: String,
    pub why: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Records {
    /// Refused publishes: when, and what was found, by account (lowercase).
    strikes: HashMap<String, Vec<(u64, String)>>,
    /// Accounts ("user:<name>") and games ("game:<id>") stopped, and why.
    suspended: HashMap<String, String>,
    reports: Vec<Report>,
    next: u64,
}

pub struct Guard {
    file: PathBuf,
    records: Mutex<Records>,
    /// Accounts that can see reports and suspend: `$MOBIUS_ADMINS`, with commas between.
    pub admins: Vec<String>,
}

fn user_key(name: &str) -> String {
    format!("user:{}", name.to_lowercase())
}

impl Guard {
    pub fn open(data: &Path) -> Result<Guard, String> {
        let file = data.join("guard.json");
        let records = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("guard.json is damaged: {e}"))?,
            Err(_) => Records::default(),
        };
        let admins = std::env::var("MOBIUS_ADMINS").unwrap_or_default();
        let admins = admins.split(',').map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect();
        Ok(Guard { file, records: Mutex::new(records), admins })
    }

    fn change<R>(&self, change: impl FnOnce(&mut Records) -> R) -> R {
        let mut records = self.records.lock().unwrap();
        let result = change(&mut records);
        if let Err(e) = serde_json::to_vec_pretty(&*records).map_err(|e| e.to_string()).and_then(|b| write_atomic(&self.file, &b)) {
            println!("{e}");
        }
        result
    }

    pub fn is_admin(&self, name: &str) -> bool {
        self.admins.contains(&name.to_lowercase())
    }

    /// Why an account is stopped, if it is.
    pub fn user_stopped(&self, name: &str) -> Option<String> {
        self.records.lock().unwrap().suspended.get(&user_key(name)).cloned()
    }

    /// Why a game is stopped: itself, or its owner.
    pub fn game_stopped(&self, id: &str, owner: &str) -> Option<String> {
        let own = self.records.lock().unwrap().suspended.get(&format!("game:{id}")).cloned();
        own.or_else(|| self.user_stopped(owner))
    }

    /// Checks a game being published; one that asks for money elsewhere is refused, and too many
    /// of those stop the account.
    pub fn check<'a>(&self, owner: &str, files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Result<(), String> {
        let Some(found) = search(files) else { return Ok(()) };
        println!("{owner} tried to publish {found}");
        let strikes = self.change(|r| {
            let strikes = r.strikes.entry(owner.to_lowercase()).or_default();
            strikes.push((now(), found.clone()));
            let count = strikes.len();
            if count >= MOST_STRIKES {
                r.suspended.insert(user_key(owner), format!("Asked for payments outside Mobius {count} times"));
            }
            count
        });
        let rest = if strikes >= MOST_STRIKES { "Your account is suspended.".to_string() } else { format!("After {} more tries like this your account is suspended.", MOST_STRIKES - strikes) };
        Err(format!("Games can only be paid for through their shop, and this one has {found}. {rest}"))
    }

    pub fn report(&self, from: &str, game: &str, player: &str, why: &str) {
        let short = |s: &str, most: usize| s.chars().filter(|c| !c.is_control()).take(most).collect::<String>();
        let report = Report { id: 0, at: now(), from: from.into(), game: short(game, 100), player: short(player, 40), why: short(why, 300) };
        self.change(|r| {
            r.next += 1;
            r.reports.push(Report { id: r.next, ..report });
            if r.reports.len() > 2000 {
                r.reports.remove(0);
            }
        });
    }

    /// Everything, for the hub's admins.
    pub fn all(&self) -> serde_json::Value {
        let r = self.records.lock().unwrap();
        json!({ "reports": r.reports, "suspended": r.suspended, "strikes": r.strikes })
    }

    /// What an admin decided: `suspend` or `restore` a "user:<name>" or "game:<id>", or `dismiss`
    /// a report.
    pub fn decide(&self, action: &str, what: &str, why: &str) -> Result<(), String> {
        let (kind, name) = what.split_once(':').unwrap_or_default();
        let key = match kind {
            "user" => user_key(name),
            "game" => what.to_string(),
            "report" => String::new(),
            _ => return Err("Say user:<name>, game:<id> or report:<number>".into()),
        };
        if kind == "user" && action == "suspend" && self.is_admin(name) {
            return Err("That's an admin".into());
        }
        self.change(|r| match action {
            "suspend" if !key.is_empty() => drop(r.suspended.insert(key, if why.is_empty() { "Suspended".into() } else { why.into() })),
            "restore" if !key.is_empty() => {
                r.suspended.remove(&key);
                if kind == "user" {
                    r.strikes.remove(&name.to_lowercase());
                }
            }
            _ => r.reports.retain(|report| report.id.to_string() != name),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ways_round_the_shop() {
        for bad in [
            "Donate at PayPal.me/someone", "https://ko-fi.com/x", "local link = \"pay\" .. \"pal\" .. \".me/x\"", "my cashapp is $me", "buy.stripe.com/abc",
            "pay\u{200b}pal", "patreon dot com slash me", "send to 0x52908400098527886E0F7030069857D2E4169EE7", "type your card number",
        ] {
            assert!(outside_payment(bad).is_some(), "{bad}");
        }
        for fine in [
            "Buy 100 coins for R$ 50", "Cash: $500", "local Cash = leaderstats.Cash", "the card shuffles", "repaypalace", "Zellea", "0xFF00FF", "cash application of force",
            "cooldown.com", "Upgrade your cash register!", "bc1",
        ] {
            assert_eq!(outside_payment(fine), None, "{fine}");
        }
        let files = [("a.luau", b"print(1)\nprint('venmo me')" as &[u8]), ("b.png", &[0xff, 0xfe])];
        assert_eq!(search(files).unwrap(), "\"venmo\" in a.luau, line 2");

        let mut filter = Filter::default();
        let mut text = "venmo me".to_string();
        assert_eq!(filter.hide(&mut text).as_deref(), Some("venmo me"));
        assert_eq!(text, "[hidden]");
        assert!(filter.hide(&mut "venmo me".to_string()).is_none(), "told of once");
        assert!(filter.hide(&mut "hello".to_string()).is_none());
    }

    #[test]
    fn strikes_lead_to_suspension_and_admins_undo_it() {
        let data = std::env::temp_dir().join(format!("mobius-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let mut guard = Guard::open(&data).unwrap();
        guard.admins.push("boss".into());
        let bad = [("main.luau", b"paypal.me/x" as &[u8])];
        for _ in 0..MOST_STRIKES {
            assert!(guard.user_stopped("Ana").is_none());
            assert!(guard.check("Ana", bad).unwrap_err().contains("main.luau, line 1"));
        }
        assert!(guard.user_stopped("ana").is_some());
        assert!(guard.game_stopped("ana.game", "Ana").is_some(), "their games stop too");
        guard.report("Bo", "ana.game", "", "asks for money");
        drop(guard);
        let mut guard = Guard::open(&data).unwrap();
        guard.admins.push("boss".into());
        assert!(guard.user_stopped("ana").is_some(), "still, after a restart");
        guard.decide("restore", "user:Ana", "").unwrap();
        guard.decide("suspend", "game:ana.game", "scam").unwrap();
        assert!(guard.user_stopped("ana").is_none());
        assert_eq!(guard.game_stopped("ana.game", "Ana").as_deref(), Some("scam"));
        assert!(guard.decide("suspend", "user:Boss", "").is_err());
        let id = guard.all()["reports"][0]["id"].as_u64().unwrap();
        guard.decide("dismiss", &format!("report:{id}"), "").unwrap();
        assert_eq!(guard.all()["reports"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&data);
    }
}
