//! The hub's money: every purchase in every game goes through here, with Stripe Connect. Players
//! pay on Stripe's own page (cards never come near Mobius); Stripe gives the developer their part
//! and the hub's owner the rest (a "destination charge" with an application fee).
//!
//! Set on the hub: `STRIPE_SECRET_KEY`, `STRIPE_WEBHOOK_SECRET` (of a webhook sent to
//! `<hub>/stripe/webhook`) and, if it isn't on Railway, `MOBIUS_PUBLIC_URL`.
//!
//! | | |
//! |---|---|
//! | `GET /api/payouts`, `POST /api/payouts` | whether the signed-in developer can be paid, and what they've sold; a Stripe page to set that up |
//! | `GET /api/games/<id>/shop` | what a game sells, and which passes the signed-in player has |
//! | `POST /api/games/<id>/buy` `{"product", "to"}` | starts a purchase: `{"purchase", "url"}`, a Stripe page to pay on; `to`: someone it's a present for |
//! | `GET /api/purchases` | what the signed-in player has bought |
//! | `GET /api/purchases/<id>` | `{"state"}`: `open`, `paid`, `expired`, `refunded` or `disputed` |
//! | `POST /stripe/webhook` | Stripe says what happened |

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::online::{hex, now, random, unhex, write_atomic};
use crate::scripting::World;
use crate::shop::{Product, Receipt};
use crate::transport::{http, percent_encode, Request, Response};

/// How long a player has to pay (Stripe's least is 30 minutes).
const OPEN_FOR: u64 = 31 * 60;
/// How old a message from Stripe may be, in seconds (so an old one can't be sent again).
const TOLERANCE: u64 = 300;
/// Someone who's had this many payments taken back by their bank can't buy any more.
const MOST_DISPUTES: usize = 2;

/// Stripe's API, with the hub owner's keys.
pub struct Stripe {
    pub key: String,
    pub webhook: String,
    pub address: String,
}

impl Stripe {
    fn from_env() -> Option<Stripe> {
        let var = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let key = var("STRIPE_SECRET_KEY")?;
        let webhook = var("STRIPE_WEBHOOK_SECRET").unwrap_or_else(|| {
            println!("WARNING: no STRIPE_WEBHOOK_SECRET, so refunds and disputes won't be noticed.");
            String::new()
        });
        Some(Stripe { key, webhook, address: "https://api.stripe.com".into() })
    }

    /// Asks Stripe for something, or (with a form) to make something. `once`: asking again with
    /// the same one does nothing more.
    fn ask(&self, path: &str, form: Option<&[(&str, String)]>, once: &str) -> Result<Value, String> {
        let auth = format!("Bearer {}", self.key);
        let mut headers = vec![("Authorization", auth.as_str())];
        let body = form.map(|form| form.iter().map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v))).collect::<Vec<_>>().join("&"));
        if body.is_some() {
            headers.push(("Content-Type", "application/x-www-form-urlencoded"));
            headers.push(("Idempotency-Key", once));
        }
        let method = if body.is_some() { "POST" } else { "GET" };
        let (status, answer) = http(method, &format!("{}/v1/{path}", self.address), &headers, body.unwrap_or_default().as_bytes(), Duration::from_secs(20))?;
        let answer: Value = serde_json::from_slice(&answer).map_err(|_| format!("Stripe said {status}"))?;
        if status != 200 {
            return Err(format!("Stripe: {}", answer["error"]["message"].as_str().unwrap_or("it didn't work")));
        }
        Ok(answer)
    }

    /// Whether a message to the webhook is really Stripe's (its `Stripe-Signature`).
    fn signed(&self, header: &str, body: &[u8], now: u64) -> bool {
        let parts: Vec<(&str, &str)> = header.split(',').filter_map(|p| p.trim().split_once('=')).collect();
        let Some(&(_, time)) = parts.iter().find(|(k, _)| *k == "t") else { return false };
        if self.webhook.is_empty() || time.parse::<u64>().is_ok_and(|t| t.abs_diff(now) > TOLERANCE) {
            return false;
        }
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, self.webhook.as_bytes());
        let signed = [time.as_bytes(), b".", body].concat();
        parts.iter().filter(|(k, _)| *k == "v1").filter_map(|(_, v)| unhex(v)).any(|v| ring::hmac::verify(&key, &signed, &v).is_ok())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Open,
    Paid,
    Expired,
    Refunded,
    Disputed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Purchase {
    user: String,
    game: String,
    product: u64,
    pass: bool,
    /// Cents: what the player pays, and how much of it is the hub's and Stripe's.
    price: u64,
    fee: u64,
    state: State,
    /// The game's scripts have given them what they bought.
    granted: bool,
    started: u64,
    /// What it was called, and for how many days it's theirs (0: for good).
    #[serde(default)]
    name: String,
    #[serde(default)]
    days: u32,
    /// Who paid, when it's a present.
    #[serde(default)]
    from: String,
    session: String,
    url: String,
    /// Stripe's name for the payment, once it's paid.
    payment: String,
}

impl Purchase {
    /// It's paid, and hasn't run out.
    fn lasts(&self) -> bool {
        self.state == State::Paid && (self.days == 0 || self.started + u64::from(self.days) * 86400 > now())
    }

    fn payer(&self) -> &str {
        if self.from.is_empty() { &self.user } else { &self.from }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Developer {
    /// Their Stripe account.
    account: String,
    /// It can be paid.
    ready: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Books {
    /// By name, lowercase.
    developers: HashMap<String, Developer>,
    purchases: HashMap<String, Purchase>,
}

pub struct Payments {
    file: PathBuf,
    pub stripe: Option<Stripe>,
    /// Where players reach this hub.
    public: String,
    books: Mutex<Books>,
}

fn owned(books: &Books, user: &str, game: &str, pass: u64) -> bool {
    let is_it = |p: &Purchase| p.pass && p.product == pass && p.game == game && p.user.eq_ignore_ascii_case(user);
    books.purchases.values().any(|p| p.lasts() && is_it(p))
}

pub type Answer = Result<Value, (u16, String)>;

fn no(status: u16, why: impl Into<String>) -> (u16, String) {
    (status, why.into())
}

impl Payments {
    pub fn open(data: &std::path::Path) -> Result<Payments, String> {
        let file = data.join("payments.json");
        let books = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("payments.json is damaged: {e}"))?,
            Err(_) => Books::default(),
        };
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let public = var("MOBIUS_PUBLIC_URL").or_else(|| var("RAILWAY_PUBLIC_DOMAIN").map(|d| format!("https://{d}")))
            .unwrap_or_else(|| format!("http://localhost:{}", var("PORT").unwrap_or_else(|| "8080".into())));
        Ok(Payments { file, stripe: Stripe::from_env(), public: public.trim_end_matches('/').into(), books: Mutex::new(books) })
    }

    fn save(&self, books: &Books) -> Result<(), String> {
        write_atomic(&self.file, &serde_json::to_vec_pretty(books).map_err(|e| e.to_string())?)
    }

    fn stripe(&self) -> Result<&Stripe, (u16, String)> {
        self.stripe.as_ref().ok_or_else(|| no(503, "This hub doesn't take payments (its owner hasn't set up Stripe)"))
    }

    // ---- developers ----

    /// Whether someone can be paid, asking Stripe until they can.
    fn ready(&self, user: &str) -> Result<bool, (u16, String)> {
        let developer = self.books.lock().unwrap().developers.get(&user.to_lowercase()).cloned().unwrap_or_default();
        if developer.ready || developer.account.is_empty() {
            return Ok(developer.ready);
        }
        let account = self.stripe()?.ask(&format!("accounts/{}", percent_encode(&developer.account)), None, "").map_err(|e| no(502, e))?;
        let ready = account["capabilities"]["transfers"] == "active";
        if ready {
            let mut books = self.books.lock().unwrap();
            books.developers.insert(user.to_lowercase(), Developer { ready, ..developer });
            self.save(&books).map_err(|e| no(500, e))?;
        }
        Ok(ready)
    }

    pub fn payouts(&self, user: &str, games: &[String]) -> Answer {
        self.stripe()?;
        let ready = self.ready(user)?;
        let books = self.books.lock().unwrap();
        let sales = books.purchases.values().filter(|p| p.state == State::Paid && games.contains(&p.game));
        let (sold, earned) = sales.fold((0, 0), |(n, cents), p| (n + 1, cents + p.price - p.fee));
        Ok(json!({ "ready": ready, "sold": sold, "earned": earned }))
    }

    /// A Stripe page where a developer sets up being paid.
    pub fn set_up_payouts(&self, user: &str) -> Answer {
        let stripe = self.stripe()?;
        let key = user.to_lowercase();
        let known = self.books.lock().unwrap().developers.get(&key).map(|d| d.account.clone());
        let account = match known {
            Some(account) => account,
            None => {
                let form = [
                    ("controller[stripe_dashboard][type]", "express".to_string()),
                    ("controller[fees][payer]", "application".into()),
                    ("controller[losses][payments]", "application".into()),
                    ("metadata[mobius_user]", user.into()),
                ];
                let made = stripe.ask("accounts", Some(&form), &format!("account-{key}")).map_err(|e| no(502, e))?;
                let account = made["id"].as_str().ok_or_else(|| no(502, "Stripe didn't make an account"))?.to_string();
                let mut books = self.books.lock().unwrap();
                books.developers.insert(key, Developer { account: account.clone(), ready: false });
                self.save(&books).map_err(|e| no(500, e))?;
                account
            }
        };
        let back = format!("{}/payouts", self.public);
        let form = [("account", account), ("refresh_url", back.clone()), ("return_url", back), ("type", "account_onboarding".into())];
        let link = stripe.ask("account_links", Some(&form), &hex(&random::<16>())).map_err(|e| no(502, e))?;
        Ok(json!({ "url": link["url"] }))
    }

    // ---- buying ----

    pub fn owns(&self, user: &str, game: &str, pass: u64) -> bool {
        owned(&self.books.lock().unwrap(), user, game, pass)
    }

    /// Starts a purchase: a Stripe page to pay on. `to`: who it's for.
    pub fn buy(&self, user: &str, to: &str, game: &str, owner: &str, product: &Product) -> Answer {
        let stripe = self.stripe()?;
        if owner.eq_ignore_ascii_case(user) {
            return Err(no(400, "This is your own game: buying from yourself would only cost you the fees"));
        }
        if !product.on_sale {
            return Err(no(400, "It isn't for sale"));
        }
        if product.pass && self.owns(to, game, product.id) {
            return Err(no(409, if to == user { "You already own it".to_string() } else { format!("{to} already owns it") }));
        }
        {
            let books = self.books.lock().unwrap();
            let theirs = || books.purchases.iter().filter(|(_, p)| p.payer().eq_ignore_ascii_case(user));
            if theirs().filter(|(_, p)| p.state == State::Disputed).count() >= MOST_DISPUTES {
                return Err(no(403, "This account can't buy things: its payments have been taken back before"));
            }
            //(asked again: the same page, rather than paying twice)
            let open = |p: &Purchase| p.state == State::Open && p.user == to && p.game == game && p.product == product.id && p.price == product.price() && p.started + 1500 > now();
            if let Some((id, p)) = theirs().find(|(_, p)| open(p)) {
                return Ok(json!({ "purchase": id, "url": p.url }));
            }
        }
        if !self.ready(owner)? {
            return Err(no(409, "This game's developer hasn't set up being paid yet"));
        }
        let account = self.books.lock().unwrap().developers.get(&owner.to_lowercase()).map(|d| d.account.clone()).unwrap_or_default();
        let id = hex(&random::<12>());
        let (price, fee) = (product.price(), product.fee());
        let form = [
            ("mode", "payment".to_string()),
            ("line_items[0][quantity]", "1".into()),
            ("line_items[0][price_data][currency]", "usd".into()),
            ("line_items[0][price_data][unit_amount]", price.to_string()),
            ("line_items[0][price_data][product_data][name]", if product.name.is_empty() { format!("Item {}", product.id) } else { product.name.clone() }),
            ("payment_intent_data[application_fee_amount]", fee.to_string()),
            ("payment_intent_data[transfer_data][destination]", account),
            ("payment_intent_data[metadata][purchase]", id.clone()),
            ("metadata[purchase]", id.clone()),
            ("client_reference_id", id.clone()),
            ("expires_at", (now() + OPEN_FOR).to_string()),
            ("success_url", format!("{}/paid", self.public)),
            ("cancel_url", format!("{}/not-paid", self.public)),
        ];
        let session = stripe.ask("checkout/sessions", Some(&form), &id).map_err(|e| no(502, e))?;
        let text = |key: &str| session[key].as_str().unwrap_or_default().to_string();
        let purchase = Purchase {
            user: to.into(), from: if to == user { String::new() } else { user.into() }, name: product.name.clone(), days: product.days, game: game.into(), product: product.id, pass: product.pass, price, fee, state: State::Open,
            granted: false, started: now(), session: text("id"), url: text("url"), payment: String::new(),
        };
        let answer = json!({ "purchase": id, "url": purchase.url });
        let mut books = self.books.lock().unwrap();
        books.purchases.insert(id, purchase);
        self.save(&books).map_err(|e| no(500, e))?;
        Ok(answer)
    }

    /// Asks Stripe whether a purchase has been paid, and for how much, and remembers it.
    fn check(&self, id: &str) -> Result<State, (u16, String)> {
        let purchase = self.books.lock().unwrap().purchases.get(id).cloned().ok_or_else(|| no(404, "No such purchase"))?;
        if purchase.state != State::Open {
            return Ok(purchase.state);
        }
        let stripe = self.stripe()?;
        let session = stripe.ask(&format!("checkout/sessions/{}", percent_encode(&purchase.session)), None, "").map_err(|e| no(502, e))?;
        let paid = session["payment_status"] == "paid" && session["amount_total"] == purchase.price && session["currency"] == "usd" && session["metadata"]["purchase"] == id;
        let state = if paid { State::Paid } else if session["status"] == "expired" { State::Expired } else { return Ok(State::Open) };
        let payment = session["payment_intent"].as_str().unwrap_or_default().to_string();
        let (state, twice) = {
            let mut books = self.books.lock().unwrap();
            //(paid for a pass twice, from two pages opened at once: the second goes back)
            let twice = paid && purchase.pass && owned(&books, &purchase.user, &purchase.game, purchase.product);
            let Some(p) = books.purchases.get_mut(id) else { return Ok(state) };
            if p.state != State::Open {
                return Ok(p.state); //(the webhook and the game asked at the same moment)
            }
            p.state = if twice { State::Refunded } else { state };
            p.payment = payment.clone();
            let state = p.state;
            self.save(&books).map_err(|e| no(500, e))?;
            (state, twice)
        };
        if twice {
            let form = [("payment_intent", payment), ("reverse_transfer", "true".into()), ("refund_application_fee", "true".into())];
            stripe.ask("refunds", Some(&form), &format!("refund-{id}")).map_err(|e| no(502, e))?;
        } else if paid {
            println!("{} paid {} cents for {} in {}", purchase.user, purchase.price, purchase.product, purchase.game);
        }
        Ok(state)
    }

    /// How a purchase is going, for whoever is making it.
    pub fn purchase(&self, user: &str, id: &str) -> Answer {
        if !self.books.lock().unwrap().purchases.get(id).is_some_and(|p| p.payer().eq_ignore_ascii_case(user)) {
            return Err(no(404, "No such purchase"));
        }
        Ok(json!({ "state": self.check(id)? }))
    }

    /// What someone has bought, or been given, newest first.
    pub fn history(&self, user: &str) -> Value {
        let books = self.books.lock().unwrap();
        let theirs = |p: &&Purchase| p.state != State::Open && p.state != State::Expired && [&p.user, &p.from].iter().any(|n| n.eq_ignore_ascii_case(user));
        let mut list: Vec<&Purchase> = books.purchases.values().filter(theirs).collect();
        list.sort_by_key(|p| std::cmp::Reverse(p.started));
        list.truncate(200);
        json!(list.iter().map(|p| json!({
            "name": p.name, "game": p.game, "price": p.price, "state": p.state, "time": p.started, "from": p.from, "to": p.user,
            "until": if p.days == 0 { 0 } else { p.started + u64::from(p.days) * 86400 },
        })).collect::<Vec<_>>())
    }

    /// Stripe says something happened.
    pub fn webhook(&self, r: &Request) -> Response {
        let Some(stripe) = &self.stripe else { return Response::text(503, "no payments here") };
        if !stripe.signed(r.header("stripe-signature").unwrap_or_default(), &r.body, now()) {
            return Response::text(400, "not signed by Stripe");
        }
        let event: Value = serde_json::from_slice(&r.body).unwrap_or_default();
        let about = &event["data"]["object"];
        let done = match event["type"].as_str().unwrap_or_default() {
            "checkout.session.completed" | "checkout.session.async_payment_succeeded" | "checkout.session.expired" => {
                let id = about["metadata"]["purchase"].as_str().unwrap_or_default();
                //(404: some other shop's on the same Stripe account)
                self.check(id).map(drop).or_else(|e| if e.0 == 404 { Ok(()) } else { Err(e) })
            }
            "charge.refunded" if about["refunded"] == true => self.take_back(about, State::Refunded),
            "charge.dispute.created" => self.take_back(about, State::Disputed),
            "charge.dispute.closed" if about["status"] == "won" => self.take_back(about, State::Paid),
            _ => Ok(()),
        };
        match done {
            Ok(()) => Response::text(200, "ok"),
            Err((status, why)) => Response::text(status, why), //(Stripe sends it again later)
        }
    }

    /// A payment was refunded or disputed (what was bought goes), or a dispute was won.
    fn take_back(&self, about: &Value, state: State) -> Result<(), (u16, String)> {
        let payment = about["payment_intent"].as_str().unwrap_or_default();
        let mut books = self.books.lock().unwrap();
        let Some(p) = books.purchases.values_mut().find(|p| !payment.is_empty() && p.payment == payment) else { return Ok(()) };
        println!("{}'s payment for {} in {} is {state:?} now", p.user, p.product, p.game);
        p.state = state;
        self.save(&books).map_err(|e| no(500, e))
    }

    /// Tells a game's room what its players own and have paid for, and hears what its scripts have
    /// given them.
    pub fn visit(&self, game: &str, world: &mut World) {
        let mut books = self.books.lock().unwrap();
        let granted = std::mem::take(&mut world.shop.granted);
        for id in &granted {
            if let Some(p) = books.purchases.get_mut(id).filter(|p| p.game == game) {
                p.granted = true;
            }
        }
        if !granted.is_empty() && let Err(e) = self.save(&books) {
            println!("{e}");
        }
        world.shop.owned.clear();
        world.shop.receipts.clear();
        world.shop.known = world.players.iter().map(|p| p.user_id).collect();
        let claims = std::mem::take(&mut world.shop.claims);
        for (id, p) in books.purchases.iter().filter(|(_, p)| p.state == State::Paid && p.game == game) {
            let Some(user) = world.players.iter().find(|w| w.name.eq_ignore_ascii_case(&p.user)).map(|w| w.user_id) else { continue };
            if p.pass && !p.lasts() {
                continue;
            }
            if p.pass {
                world.shop.owned.insert((user, p.product));
            } else if !p.granted {
                world.shop.receipts.push(Receipt { purchase: id.clone(), user, product: p.product });
            }
        }
        for (user, product) in claims {
            let name = world.players.iter().find(|w| w.user_id == user).map(|w| w.name.as_str()).unwrap_or_default();
            let paid = |p: &Purchase| p.state == State::Paid && p.game == game && p.product == product && p.payer().eq_ignore_ascii_case(name);
            let bought = books.purchases.values().any(|p| paid(p) && p.started + 2 * OPEN_FOR > now());
            world.shop.answers.push((user, product, bought));
        }
    }
}

#[cfg(all(test, feature = "roblox"))]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;
    use crate::netplay::Session;
    use crate::online::{self, pack, Hub};
    use crate::shop::{earned_on_roblox, Shop};
    use crate::testing::Place;
    use crate::scripting::net::Side;
    use crate::transport::{percent_decode, Listener};

    /// Stands in for Stripe: what it was asked (method, path, form), and its checkout pages.
    #[derive(Default)]
    struct Fake {
        asked: Vec<(String, String, HashMap<String, String>)>,
        pages: HashMap<String, Value>,
    }

    fn fake_stripe() -> (String, Arc<Mutex<Fake>>, Listener) {
        let fake = Arc::new(Mutex::new(Fake::default()));
        let answering = fake.clone();
        let listener = Listener::bind_with(0, Some(Arc::new(move |r: Request| {
            assert_eq!(r.header("authorization"), Some("Bearer sk_test_fake"));
            let mut fake = answering.lock().unwrap();
            let body = String::from_utf8(r.body.clone()).unwrap();
            let form: HashMap<String, String> = body.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (percent_decode(k), percent_decode(v))).collect();
            let parts: Vec<&str> = r.path.trim_start_matches("/v1/").split('/').collect();
            let answer = match (r.method.as_str(), parts.as_slice()) {
                ("POST", ["accounts"]) => json!({ "id": "acct_dev" }),
                ("GET", ["accounts", "acct_dev"]) => json!({ "id": "acct_dev", "capabilities": { "transfers": "active" } }),
                ("POST", ["account_links"]) => json!({ "url": "https://connect.stripe.com/setup/x" }),
                ("POST", ["checkout", "sessions"]) => {
                    let id = format!("cs_{}", fake.pages.len());
                    let page = json!({
                        "id": id, "url": format!("https://checkout.stripe.com/{id}"), "status": "open", "payment_status": "unpaid", "currency": "usd",
                        "amount_total": form["line_items[0][price_data][unit_amount]"].parse::<u64>().unwrap(), "payment_intent": format!("pi_{id}"),
                        "metadata": { "purchase": form["metadata[purchase]"] },
                    });
                    fake.pages.insert(id, page.clone());
                    page
                }
                ("GET", ["checkout", "sessions", id]) => fake.pages[*id].clone(),
                ("POST", ["refunds"]) => json!({ "id": "re_1" }),
                _ => return Response::json(404, &json!({ "error": { "message": "no such thing" } })),
            };
            fake.asked.push((r.method.clone(), r.path.clone(), form));
            Response::json(200, &answer)
        }))).unwrap();
        (format!("http://localhost:{}", listener.port), fake, listener)
    }

    fn signed(body: &Value, at: u64, secret: &str) -> Request {
        let body = body.to_string();
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
        let tag = hex(ring::hmac::sign(&key, format!("{at}.{body}").as_bytes()).as_ref());
        Request { method: "POST".into(), path: "/stripe/webhook".into(), headers: vec![("Stripe-Signature".into(), format!("t={at},v1={tag}"))], body: body.into_bytes(), ..Default::default() }
    }

    const GAME: &str = r#"
        local shop = game:GetService("MarketplaceService")
        shop.ProcessReceipt = function(r)
            workspace:SetAttribute("Coins", (workspace:GetAttribute("Coins") or 0) + 100)
            workspace:SetAttribute("Receipt", r.ProductId .. " " .. r.CurrencySpent .. " " .. tostring(r.PlayerId == game.Players:GetPlayers()[1].UserId))
            return Enum.ProductPurchaseDecision.PurchaseGranted
        end
        shop.PromptGamePassPurchaseFinished:Connect(function(player, pass, bought)
            workspace:SetAttribute("Pass", player.Name .. " " .. pass .. " " .. tostring(bought))
        end)
        shop.PromptProductPurchaseFinished:Connect(function(user, product, bought)
            workspace:SetAttribute("Product", product .. " " .. tostring(bought))
        end)
        local function joined(player)
            workspace:SetAttribute("Owned", tostring(shop:UserOwnsGamePassAsync(player.UserId, 11)))
            workspace:SetAttribute("Info", shop:GetProductInfo(11, Enum.InfoType.GamePass).Name .. " " .. shop:GetProductInfo(22).PriceInRobux)
            shop:PromptGamePassPurchase(player, 11)
        end
        game.Players.PlayerAdded:Connect(joined)
        for _, p in game.Players:GetPlayers() do task.spawn(joined, p) end
    "#;

    fn place(name: &str, code: &str) -> (Place, Vec<Product>) {
        let mut place = Place::new(name);
        place.script(Side::Server, code);
        let products = vec![
            Product { id: 11, name: "VIP".into(), pass: true, robux: Some(1000), earns: earned_on_roblox(1000), on_sale: true, ..Default::default() },
            Product { id: 22, name: "Coins".into(), robux: Some(100), earns: earned_on_roblox(100), on_sale: true, ..Default::default() },
        ];
        crate::shop::save(&place.project, &products).unwrap();
        (place, products)
    }

    fn attribute(world: &World, name: &str) -> String {
        let found = world.scene.entities.iter().find(|e| e.name == "Workspace").and_then(|e| e.roblox.as_ref()?.attributes.get(name).cloned());
        found.map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_default()
    }

    /// Plays until `done`, or for 10 seconds.
    fn play(session: &mut Session, world: &mut World, what: &str, done: impl Fn(&World) -> bool) {
        let start = Instant::now();
        while !done(world) {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}: {:?}", world.scene.entities.iter().find(|e| e.name == "Workspace").map(|e| &e.roblox));
            session.before(world, 0.02);
            session.after(world, 0.02);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn buying_in_a_published_game() {
        let (address, stripe, _listening) = fake_stripe();
        let (place, _) = place("payments", GAME);
        std::fs::create_dir_all(place.project.join("scenes")).unwrap();
        crate::scene::save_scene(&place.project.join("scenes/main.wscene"), &place.scene).unwrap();
        std::fs::write(place.project.join("project.json"), r#"{"name":"G","start_scene":"scenes/main.wscene"}"#).unwrap();
        let data = place.project.join("hub");
        let mut hub = Hub::open(data.clone()).unwrap();
        hub.payments.stripe = Some(Stripe { key: "sk_test_fake".into(), webhook: "whsec_fake".into(), address });
        let hub = Arc::new(hub);
        let (dev, ana) = (hub.signup("Dev", "password1").unwrap(), hub.signup("Ana", "password1").unwrap());
        let ask = |who: &str, method: &str, path: &str, body: Value| {
            let headers = vec![("Authorization".into(), format!("Bearer {who}"))];
            let r = hub.handle(Request { method: method.into(), path: path.into(), headers, body: body.to_string().into_bytes(), ..Default::default() });
            (r.status, serde_json::from_slice::<Value>(&r.body).unwrap_or_default())
        };
        let game = hub.publish("Dev", "G", &pack::pack_where(&place.project, |p| pack::for_server(p) && !p.starts_with("hub/")).unwrap()).unwrap();
        let buy = format!("/api/games/{}/buy", game.id);

        //nobody can buy before the developer can be paid, nor the developer their own
        assert_eq!(ask(&ana, "POST", &buy, json!({ "product": 11 })).0, 409);
        let (status, link) = ask(&dev, "POST", "/api/payouts", json!({}));
        assert_eq!((status, link["url"].as_str()), (200, Some("https://connect.stripe.com/setup/x")));
        assert_eq!(ask(&dev, "GET", "/api/payouts", json!({})).1["ready"], true);
        assert_eq!(ask(&dev, "POST", &buy, json!({ "product": 11 })).0, 400);
        assert_eq!(ask("", "POST", &buy, json!({ "product": 11 })).0, 401);
        assert_eq!(ask(&ana, "POST", &buy, json!({ "product": 99 })).0, 404);

        //Ana joins, as herself (whatever her machine says she's called), and is offered the pass
        let listener = Listener::bind(0).unwrap();
        let port = listener.port;
        let letting_in = hub.clone();
        std::thread::spawn(move || loop {
            for c in listener.accept() {
                letting_in.join(c);
            }
            std::thread::sleep(Duration::from_millis(5));
        });
        let ticket = ask(&ana, "POST", "/api/ticket", json!({ "game": game.id })).1;
        let room = online::join_url(&format!("http://localhost:{port}"), &game.id, &game.fingerprint);
        let url = format!("{room}?ticket={}", ticket["ticket"].as_str().unwrap());
        let join = |url: &str| {
            let mut world = World::new(crate::scene::load_scene(&place.project.join("scenes/main.wscene")).unwrap(), place.project.clone());
            let session = Session::join(&mut world, "Dev", url).unwrap();
            (world, session)
        };
        let (mut world, mut session) = join(&url);
        let user = world.me().unwrap().user_id;
        assert_eq!(world.me().unwrap().name, "Ana");
        assert!(join(&url).0.me().unwrap().name.starts_with("Guest"), "a ticket works once");
        play(&mut session, &mut world, "the offer", |w| !w.shop.offers.is_empty());
        assert_eq!(world.shop.offers, [(user, 11)]);
        assert!(!world.shop.pretend);
        assert_eq!((attribute(&world, "Owned"), attribute(&world, "Info")), ("false".into(), "VIP 100".into()));

        //saying it's paid doesn't make it so
        world.shop.closed(user, 11, true);
        play(&mut session, &mut world, "the lie", |w| attribute(w, "Pass") == "Ana 11 false");

        //she pays: 1000 R$ is $2.66 to the developer, and a fifth to the hub on top of the fees
        let (status, bought) = ask(&ana, "POST", &buy, json!({ "product": 11 }));
        assert_eq!(status, 200);
        assert_eq!(ask(&ana, "POST", &buy, json!({ "product": 11 })).1, bought, "asked twice, the same page");
        let form = stripe.lock().unwrap().asked.last().unwrap().2.clone();
        assert_eq!((form["line_items[0][price_data][unit_amount]"].as_str(), form["payment_intent_data[application_fee_amount]"].as_str()), ("384", "118"));
        assert_eq!(form["payment_intent_data[transfer_data][destination]"], "acct_dev");
        let state = format!("/api/purchases/{}", bought["purchase"].as_str().unwrap());
        assert_eq!(ask(&ana, "GET", &state, json!({})).1["state"], "open");
        assert_eq!(ask(&dev, "GET", &state, json!({})).0, 404, "someone else's");
        let pay = |page: &str| {
            let mut stripe = stripe.lock().unwrap();
            let page = stripe.pages.get_mut(page).unwrap();
            (page["status"], page["payment_status"]) = ("complete".into(), "paid".into());
            page.clone()
        };
        pay("cs_0");
        assert_eq!(ask(&ana, "GET", &state, json!({})).1["state"], "paid");
        assert_eq!(ask(&ana, "POST", &buy, json!({ "product": 11 })).0, 409, "owned already");
        world.shop.closed(user, 11, true);
        play(&mut session, &mut world, "the pass", |w| attribute(w, "Pass") == "Ana 11 true" && w.shop.owns(user, 11) == Some(true));

        //coins, which Stripe tells of: handed out once
        ask(&ana, "POST", &buy, json!({ "product": 22 }));
        let event = json!({ "type": "checkout.session.completed", "data": { "object": pay("cs_1") } });
        assert_eq!(hub.handle(signed(&event, now(), "whsec_wrong")).status, 400);
        assert_eq!(hub.handle(signed(&event, now() - 1000, "whsec_fake")).status, 400, "an old message");
        for _ in 0..2 {
            assert_eq!(hub.handle(signed(&event, now(), "whsec_fake")).status, 200);
        }
        play(&mut session, &mut world, "the coins", |w| attribute(w, "Receipt") == "22 100 true");
        world.shop.closed(user, 22, true);
        play(&mut session, &mut world, "the product", |w| attribute(w, "Product") == "22 true");
        let until = Instant::now() + Duration::from_secs(2);
        play(&mut session, &mut world, "a while", |_| Instant::now() > until);
        assert_eq!(attribute(&world, "Coins").trim_end_matches(".0"), "100");

        //a present: Ana pays, and it's the developer's friend who gets it
        hub.signup("Ben", "password1").unwrap();
        assert_eq!(ask(&ana, "POST", &buy, json!({ "product": 11, "to": "nobody" })).0, 404);
        let (status, _) = ask(&ana, "POST", &buy, json!({ "product": 11, "to": "ben" }));
        assert_eq!(status, 200);
        let event = json!({ "type": "checkout.session.completed", "data": { "object": pay("cs_2") } });
        assert_eq!(hub.handle(signed(&event, now(), "whsec_fake")).status, 200);
        assert!(hub.payments.owns("Ben", &game.id, 11));
        let bought = ask(&ana, "GET", "/api/purchases", json!({})).1;
        assert_eq!((bought.as_array().unwrap().len(), bought[0]["name"].is_string()), (3, true));

        //a pass for a month runs out
        {
            let mut books = hub.payments.books.lock().unwrap();
            let p = books.purchases.values_mut().find(|p| p.user == "Ben").unwrap();
            (p.days, p.started) = (30, now() - 29 * 86400);
        }
        assert!(hub.payments.owns("Ben", &game.id, 11));
        hub.payments.books.lock().unwrap().purchases.values_mut().find(|p| p.user == "Ben").unwrap().started -= 2 * 86400;
        assert!(!hub.payments.owns("Ben", &game.id, 11));

        //a game that has to be bought
        hub.games.lock().unwrap().get_mut(&game.id).unwrap().entry = Some(crate::online::Entry { product: 11, price: 384 });
        assert!(hub.may_play("Ana", &game.id).is_ok() && hub.may_play("dev", &game.id).is_ok());
        assert!(hub.may_play("Ben", &game.id).unwrap_err().contains("$3.84"));
        hub.games.lock().unwrap().get_mut(&game.id).unwrap().entry = None;

        //what's counted of it, for its owner only
        let stats = format!("/api/games/{}/stats", game.id);
        assert_eq!(ask(&ana, "GET", &stats, json!({})).0, 403);
        let counted = ask(&dev, "GET", &stats, json!({})).1;
        assert!(counted.as_array().unwrap().iter().any(|c| c["what"] == "visits" && c["count"].as_f64() >= Some(1.0)), "{counted}");

        //it's all still there after a restart, until the bank takes the money back
        let again = Payments::open(&data).unwrap();
        assert!(again.owns("ana", &game.id, 11));
        assert!(again.books.lock().unwrap().purchases.values().all(|p| !p.pass == p.granted));
        let event = json!({ "type": "charge.dispute.created", "data": { "object": { "payment_intent": "pi_cs_0" } } });
        assert_eq!(hub.handle(signed(&event, now(), "whsec_fake")).status, 200);
        play(&mut session, &mut world, "the dispute", |w| w.shop.owns(user, 11) == Some(false));

        //she joins from another machine: the first one is sent away
        let ticket = ask(&ana, "POST", "/api/ticket", json!({ "game": game.id })).1;
        let (mut world, mut session) = join(&format!("{room}?ticket={}", ticket["ticket"].as_str().unwrap()));
        assert_eq!(world.me().unwrap().name, "Ana");

        //a suspended game closes, with its shop
        hub.guard.decide("suspend", &format!("game:{}", game.id), "a scam").unwrap();
        let start = Instant::now();
        while !session.before(&mut world, 0.02).iter().any(|said| said.contains("a scam")) {
            assert!(start.elapsed() < Duration::from_secs(10), "still open");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ask(&ana, "POST", &buy, json!({ "product": 22 })).0, 403);
        assert_eq!(ask(&ana, "GET", "/api/games", json!({})).1, json!([]));
        assert_eq!(ask(&ana, "GET", "/api/admin", json!({})).0, 403);
        let _ = std::fs::remove_dir_all(&place.project);
    }

    /// In the editor buying is pretend: the game's scripts see it happen, and nobody pays.
    #[test]
    fn trying_out_purchases() {
        let (place, _) = place("pretend", GAME);
        let mut world = World::new(place.scene.clone(), place.project.clone());
        world.shop = Shop { pretend: true, ..Shop::of(&place.project) };
        let mut session = Session::host(&mut world, "Ana", None, None).unwrap();
        let user = world.me().unwrap().user_id;
        play(&mut session, &mut world, "the offer", |w| !w.shop.offers.is_empty());
        world.shop.closed(user, 11, true);
        world.shop.closed(user, 22, true);
        play(&mut session, &mut world, "what was bought", |w| attribute(w, "Pass") == "Ana 11 true" && attribute(w, "Product") == "22 true" && !attribute(w, "Coins").is_empty());
        let _ = std::fs::remove_dir_all(&place.project);
    }
}
