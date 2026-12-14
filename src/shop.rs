//! What a game sells: passes (owned for good, or for some days) and products (bought again and
//! again), listed in
//! the project's `shop.json`. Every sale goes through the hub and Stripe (see `payments`); here is
//! what things cost, and what a running game's scripts and its player know of the shop.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "shop.json";

/// What Roblox pays a developer for a Robux (its DevEx rate), and how much of a price in Robux the
/// developer gets.
const DOLLARS_PER_ROBUX: f64 = 0.0038;
const ROBLOX_SHARE: f64 = 0.70;
/// Mobius's part of a price, and Stripe's (a part, and some cents).
const CUT: f64 = 0.20;
const CARD_PART: f64 = 0.029;
const CARD_CENTS: f64 = 30.0;
/// The least a card can be charged, in cents.
const LEAST: u64 = 50;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Product {
    pub id: u64,
    pub name: String,
    pub description: String,
    /// Owned for good once bought, and bought only once.
    pub pass: bool,
    /// What it costs on Roblox, for one that came from there.
    pub robux: Option<u64>,
    /// What the developer gets for each, in cents.
    pub earns: f64,
    pub on_sale: bool,
    /// A pass that's owned for this many days, then has to be bought again (Roblox's
    /// subscriptions, but nobody's charged by themselves). 0: for good.
    pub days: u32,
    /// A pass that has to be bought to play at all.
    pub entry: bool,
    /// A sale: how much less it costs for now, in percent.
    pub off: u32,
}

/// What the developer gets on Roblox for something at this price, in cents.
pub fn earned_on_roblox(robux: u64) -> f64 {
    robux as f64 * ROBLOX_SHARE * DOLLARS_PER_ROBUX * 100.0
}

impl Product {
    /// What the developer gets now, in cents (less during a sale).
    fn earned(&self) -> f64 {
        self.earns.max(0.0) * (1.0 - f64::from(self.off.min(100)) / 100.0)
    }

    /// What a player pays, in cents: the developer's part, Mobius's cut and Stripe's fee.
    pub fn price(&self) -> u64 {
        let price = (self.earned() + CARD_CENTS) / (1.0 - CUT - CARD_PART);
        ((price - 1e-9).ceil() as u64).max(LEAST)
    }

    /// How much of the price doesn't go to the developer, in cents.
    pub fn fee(&self) -> u64 {
        self.price() - (self.earned() - 1e-9).ceil() as u64
    }

    /// Its price as Roblox's scripts ask for it.
    pub fn in_robux(&self) -> u64 {
        let full = self.robux.map_or(self.earns / earned_on_roblox(1), |r| r as f64);
        (full * (1.0 - f64::from(self.off.min(100)) / 100.0)).round() as u64
    }
}

pub fn dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

pub fn load(project: &Path) -> Vec<Product> {
    std::fs::read(project.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(project: &Path, products: &[Product]) -> Result<(), String> {
    crate::project::write_file(&project.join(FILE), &serde_json::to_string_pretty(products).map_err(|e| e.to_string())?)
}

/// A product someone paid for, until the game's scripts say they've given it to them.
#[derive(Clone, Debug, PartialEq)]
pub struct Receipt {
    pub purchase: String,
    pub user: u64,
    pub product: u64,
}

/// A running game's shop. Its server knows who owns what; a player's machine knows what its own
/// player owns. Players go by UserId.
#[derive(Default)]
pub struct Shop {
    pub products: Vec<Product>,
    /// (user, pass)
    pub owned: HashSet<(u64, u64)>,
    pub receipts: Vec<Receipt>,
    /// Purchases scripts have given what was bought for.
    pub granted: Vec<String>,
    /// What scripts offered players to buy (user, product), until it's shown.
    pub offers: Vec<(u64, u64)>,
    /// What came of it (user, product, whether they bought it), until scripts hear.
    pub answers: Vec<(u64, u64, bool)>,
    /// Buying is pretend, and free: a game tried out in the editor.
    pub pretend: bool,
    /// Someone else says what's owned (the hub, or a client's server): what isn't `known` about
    /// a player yet will be in a moment.
    pub waits: bool,
    pub known: HashSet<u64>,
    /// Players who say they've paid (user, product), until the hub has been asked.
    pub claims: Vec<(u64, u64)>,
    /// A player's machine: what came of offers (product, bought), to tell the server.
    pub tell: Vec<(u64, bool)>,
    /// A player's machine: the hub the game is played on, and its id there.
    pub hub: Option<(String, String)>,
}

/// What a server tells a player's machine about the shop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct News {
    pub products: Vec<Product>,
    pub owned: Vec<u64>,
    pub pretend: bool,
}

impl Shop {
    /// A project's, as it is when the game starts.
    pub fn of(project: &Path) -> Shop {
        Shop { products: load(project), pretend: cfg!(feature = "editor"), ..Default::default() }
    }

    /// Whether someone has a pass; None: not known yet.
    pub fn owns(&self, user: u64, pass: u64) -> Option<bool> {
        (!self.waits || self.known.contains(&user)).then(|| self.owned.contains(&(user, pass)))
    }

    /// What to tell `user`'s machine; None: nothing's known yet.
    pub fn news(&self, user: u64) -> Option<News> {
        if self.waits && !self.known.contains(&user) {
            return None;
        }
        let mut owned: Vec<u64> = self.owned.iter().filter(|(u, _)| *u == user).map(|(_, p)| *p).collect();
        owned.sort();
        Some(News { products: self.products.clone(), owned, pretend: self.pretend })
    }

    /// On `user`'s machine: what the server said.
    pub fn hear(&mut self, user: u64, news: News) {
        self.owned = news.owned.into_iter().map(|p| (user, p)).collect();
        (self.products, self.pretend) = (news.products, news.pretend);
        self.known.insert(user);
    }

    /// On `user`'s machine: the window offering something was closed.
    pub fn closed(&mut self, user: u64, product: u64, bought: bool) {
        if self.waits {
            self.answers.push((user, product, bought));
            self.tell.push((product, bought));
        } else {
            self.answered(user, product, bought);
        }
    }

    pub fn product(&self, id: u64) -> Option<&Product> {
        self.products.iter().find(|p| p.id == id)
    }

    /// A player's machine says what came of an offer. Its word counts for nothing: only a pretend
    /// purchase happens here; real ones come from the hub.
    pub fn answered(&mut self, user: u64, product: u64, bought: bool) {
        if self.waits && bought {
            return self.claims.push((user, product));
        }
        let pass = self.product(product).is_some_and(|p| p.pass);
        if self.pretend && bought && pass {
            self.owned.insert((user, product));
        } else if self.pretend && bought {
            let purchase = format!("test-{user}-{product}-{}", self.granted.len() + self.receipts.len());
            self.receipts.push(Receipt { purchase, user, product });
        }
        let has = if pass { self.owned.contains(&(user, product)) } else { self.receipts.iter().any(|r| (r.user, r.product) == (user, product)) };
        self.answers.push((user, product, bought && has));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_developer_earns_what_roblox_paid_and_the_cut_is_a_fifth() {
        for robux in [1, 25, 100, 499, 1000, 10_000] {
            let p = Product { robux: Some(robux), earns: earned_on_roblox(robux), ..Default::default() };
            let (price, fee) = (p.price() as f64, p.fee() as f64);
            assert!(price - fee >= p.earns, "{robux} R$: the developer gets {} of {}", price - fee, p.earns);
            let kept = fee - (price * CARD_PART + CARD_CENTS);
            assert!(kept >= price * CUT - 1.0 && (price as u64 == LEAST || kept <= price * CUT + 1.0), "{robux} R$ at {price}: {kept} kept");
            assert_eq!(p.in_robux(), robux);
        }
        let thousand = Product { robux: Some(1000), earns: earned_on_roblox(1000), ..Default::default() };
        let half = Product { off: 50, ..thousand.clone() };
        assert_eq!((thousand.price(), half.price(), half.in_robux()), (384, 212, 500));
        assert_eq!(dollars(1205), "$12.05");
    }
}
