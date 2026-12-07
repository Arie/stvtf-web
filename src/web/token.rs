//! Start tokens from a site in front of this server (serveme.tf): it signs the user in and decides
//! what they may watch, then hands the browser a short-lived token for us. The token is
//! AES-256-GCM encrypted, so the `SourceTV` password inside it is never readable in a URL:
//! base64url(12-byte nonce | ciphertext | 16-byte tag) of `{"connect", "owner", "exp"}`, or of
//! `{"demo", "owner", "exp"}` for a demos.tf demo, with an optional `"reservation"` (the site's
//! reservation number). `{"list": true, "exp"}` lets the site read the list of matches instead,
//! and `{"signin": {"uid", "name", "streamer"}, "exp"}` signs its user in to the rooms: we keep
//! that in a cookie sealed the same way (see [`User`]). A sign-in token signs in once; with a
//! `"state"` (the `state` we sent the browser to the site with), only the browser that began
//! that sign-in.

use std::collections::HashMap;
use std::sync::Mutex;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, Generate, Key, KeyInit, Nonce};
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

/// What a site's token says: the match to watch, for whom, and until when (Unix seconds).
#[derive(Deserialize)]
struct Claims {
    connect: Option<String>,
    /// A demos.tf demo, by its number, instead of a server.
    demo: Option<u64>,
    owner: Option<String>,
    /// The site's reservation the server belongs to.
    reservation: Option<u64>,
    /// A token to list the matches with, which starts none.
    #[serde(default)]
    list: bool,
    /// A user of the site, signing in to the rooms.
    signin: Option<User>,
    /// The sign-in it is for, if the site says.
    state: Option<String>,
    exp: u64,
}

/// A user of the site, signed in: their Steam id, name there, and whether they are a streamer
/// or more (who may make themselves admin in any room).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct User {
    pub uid: String,
    pub name: String,
    #[serde(default)]
    pub streamer: bool,
}

/// A signed-in user as kept in their cookie, until `exp`.
#[derive(Deserialize, Serialize)]
struct Kept {
    #[serde(flatten)]
    user: User,
    exp: u64,
}

/// How long a sign-in lasts, in seconds.
pub const SIGNED_IN_FOR: u64 = 30 * 24 * 3600;

/// A server's connect string, or a demos.tf demo to play.
#[derive(Debug, PartialEq)]
pub enum Source {
    Connect(String),
    Demo(u64),
}

#[derive(Debug)]
pub struct Start {
    pub source: Source,
    /// Who asked for it, a Steam id: the first to open a match has a say in its voice.
    pub owner: Option<String>,
    pub reservation: Option<u64>,
}

pub struct Keys {
    cipher: Aes256Gcm,
    /// The sign-in tokens this process took, until when each is good: none signs in twice here.
    used: Mutex<HashMap<Vec<u8>, u64>>,
}

/// AES-256-GCM: the key, and the nonce before and tag after the ciphertext in a token.
const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;

impl Keys {
    /// The shared key as 64 hex digits.
    pub fn from_hex(hex: &str) -> Result<Self> {
        let hex = hex.trim();
        // Checked first: slicing a non-ASCII key into pairs of bytes would panic.
        if hex.len() != 2 * KEY_BYTES || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("cannot use the token key: it must be {} hex digits ({KEY_BYTES} bytes)", 2 * KEY_BYTES);
        }
        let bytes = (0..KEY_BYTES)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|_| anyhow!("cannot use the token key: it must be hex"))?;
        let cipher = Aes256Gcm::new_from_slice(&bytes).map_err(|_| anyhow!("cannot use the token key"))?;
        Ok(Keys { cipher, used: Mutex::default() })
    }

    /// A key made up now, that nobody else has.
    pub fn random() -> Self {
        Keys { cipher: Aes256Gcm::new(&Key::<Aes256Gcm>::generate()), used: Mutex::default() }
    }

    /// 12-byte random nonce | ciphertext | tag, the layout of the tokens.
    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let nonce = Nonce::<Aes256Gcm>::generate();
        let mut out = nonce.to_vec();
        out.extend(self.cipher.encrypt(&nonce, plain).expect("internal error: AES-GCM cannot encrypt a buffer in memory"));
        out
    }

    pub fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < NONCE_BYTES + TAG_BYTES {
            bail!("too short");
        }
        let (nonce, data) = sealed.split_at(NONCE_BYTES);
        let nonce = Nonce::<Aes256Gcm>::try_from(nonce)?;
        self.cipher.decrypt(&nonce, data).map_err(|_| anyhow!("does not decrypt with this key"))
    }

    fn claims(&self, token: &str, now: u64) -> Result<Claims> {
        let raw = URL_SAFE_NO_PAD.decode(token.trim()).map_err(|_| anyhow!("malformed token"))?;
        let plain = self.unseal(&raw).map_err(|_| anyhow!("invalid token"))?;
        let claims: Claims = serde_json::from_slice(&plain).map_err(|_| anyhow!("invalid token"))?;
        if claims.exp < now {
            bail!("this link has expired; open the match again from the site");
        }
        Ok(claims)
    }

    pub fn open(&self, token: &str, now: u64) -> Result<Start> {
        let claims = self.claims(token, now)?;
        let source = match (claims.connect, claims.demo, claims.list, claims.signin) {
            (Some(connect), None, false, None) => Source::Connect(connect),
            (None, Some(demo), false, None) => Source::Demo(demo),
            _ => bail!("invalid token"),
        };
        Ok(Start { source, owner: claims.owner, reservation: claims.reservation })
    }

    /// A token that asks a site who Discord user `discord` is, good for a minute from `now`.
    pub fn link_token(&self, discord: &str, now: u64) -> String {
        URL_SAFE_NO_PAD.encode(self.seal(serde_json::json!({ "link": discord, "exp": now + 60 }).to_string().as_bytes()))
    }

    /// A token that asks a site how its league knows players, good for a minute from `now`.
    pub fn league_token(&self, now: u64) -> String {
        URL_SAFE_NO_PAD.encode(self.seal(serde_json::json!({ "league": true, "exp": now + 60 }).to_string().as_bytes()))
    }

    /// Whether `token` lets its holder list the matches.
    pub fn open_list(&self, token: &str, now: u64) -> Result<()> {
        let claims = self.claims(token, now)?;
        if !claims.list || claims.connect.is_some() || claims.demo.is_some() || claims.signin.is_some() {
            bail!("invalid token");
        }
        Ok(())
    }

    /// The user a sign-in token signs in. Once per process: another process, or the same after a
    /// restart, takes it again until it expires. A token that names a sign-in's `state` signs in
    /// only that browser; serveme does not seal one in yet.
    pub fn open_signin(&self, token: &str, state: &str, now: u64) -> Result<User> {
        let claims = self.claims(token, now)?;
        let Some(user) = claims.signin.filter(|_| !claims.list && claims.connect.is_none() && claims.demo.is_none()) else {
            bail!("invalid token");
        };
        if claims.state.is_some_and(|theirs| theirs != state) {
            bail!("Sign in again");
        }
        let raw = URL_SAFE_NO_PAD.decode(token.trim()).map_err(|_| anyhow!("malformed token"))?;
        let mut spent = crate::sync::lock(&self.used);
        spent.retain(|_, exp| *exp >= now);
        if spent.insert(raw, claims.exp).is_some() {
            bail!("Sign in again");
        }
        Ok(user)
    }

    /// `user`'s cookie, good for [`SIGNED_IN_FOR`] from `now`.
    pub fn keep(&self, user: &User, now: u64) -> String {
        let kept = Kept { user: user.clone(), exp: now + SIGNED_IN_FOR };
        URL_SAFE_NO_PAD.encode(self.seal(&serde_json::to_vec(&kept).expect("internal error: a user does not serialize")))
    }

    /// The user a cookie from [`Keys::keep`] keeps, while it lasts.
    pub fn kept(&self, cookie: &str, now: u64) -> Option<User> {
        let plain = self.unseal(&URL_SAFE_NO_PAD.decode(cookie).ok()?).ok()?;
        let kept: Kept = serde_json::from_slice(&plain).ok()?;
        (kept.exp >= now).then_some(kept.user)
    }
}

/// A token as the site makes them, for tests.
#[cfg(test)]
pub fn seal(key_hex: &str, json: &str, nonce: [u8; NONCE_BYTES]) -> String {
    let keys = Keys::from_hex(key_hex).unwrap();
    let mut raw = nonce.to_vec();
    raw.extend(keys.cipher.encrypt(&nonce.into(), json.as_bytes()).unwrap());
    URL_SAFE_NO_PAD.encode(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    fn seal(json: &str, nonce: [u8; NONCE_BYTES]) -> String {
        super::seal(KEY, json, nonce)
    }

    #[test]
    fn opens_a_valid_token() {
        let t = seal(r#"{"connect":"connect 1.2.3.4:27020; password \"tv\"","owner":"76561197960497430","exp":2000}"#, [7; 12]);
        let s = Keys::from_hex(KEY).unwrap().open(&t, 1000).unwrap();
        assert_eq!(s.source, Source::Connect(r#"connect 1.2.3.4:27020; password "tv""#.into()));
        assert_eq!(s.owner.as_deref(), Some("76561197960497430"));
        let unlimited = seal(r#"{"connect":"1.2.3.4:27020","owner":null,"exp":2000}"#, [8; 12]);
        assert!(Keys::from_hex(KEY).unwrap().open(&unlimited, 1000).unwrap().owner.is_none());
        let demo = seal(r#"{"demo":1527264,"owner":null,"exp":2000}"#, [9; 12]);
        assert_eq!(Keys::from_hex(KEY).unwrap().open(&demo, 1000).unwrap().source, Source::Demo(1_527_264));
        let reserved = seal(r#"{"connect":"1.2.3.4:27020","owner":null,"reservation":1291843,"exp":2000}"#, [10; 12]);
        assert_eq!(Keys::from_hex(KEY).unwrap().open(&reserved, 1000).unwrap().reservation, Some(1_291_843));
    }

    #[test]
    fn list_tokens_list_and_start_nothing() {
        let keys = Keys::from_hex(KEY).unwrap();
        let list = seal(r#"{"list":true,"exp":2000}"#, [11; 12]);
        assert!(keys.open_list(&list, 1000).is_ok());
        assert!(keys.open_list(&list, 2001).is_err());
        assert!(keys.open(&list, 1000).is_err());
        let start = seal(r#"{"connect":"1.2.3.4:27020","exp":2000}"#, [12; 12]);
        assert!(keys.open_list(&start, 1000).is_err());
        for both in [r#"{"list":true,"connect":"1.2.3.4:27020","exp":2000}"#, r#"{"list":true,"demo":1,"exp":2000}"#] {
            let t = seal(both, [13; 12]);
            assert!(keys.open(&t, 1000).is_err() && keys.open_list(&t, 1000).is_err(), "{both}");
        }
    }

    #[test]
    fn sign_in_tokens_sign_in_and_start_nothing() {
        let keys = Keys::from_hex(KEY).unwrap();
        let t = seal(r#"{"signin":{"uid":"76561197960497430","name":"Arie","streamer":true},"exp":2000}"#, [14; 12]);
        let user = keys.open_signin(&t, "s1", 1000).unwrap();
        assert_eq!(user, User { uid: "76561197960497430".into(), name: "Arie".into(), streamer: true });
        assert!(keys.open(&t, 1000).is_err() && keys.open_list(&t, 1000).is_err());
        assert!(Keys::from_hex(KEY).unwrap().open_signin(&t, "s1", 2001).is_err());
        let start = seal(r#"{"connect":"1.2.3.4:27020","exp":2000}"#, [15; 12]);
        assert!(keys.open_signin(&start, "s1", 1000).is_err());
    }

    #[test]
    fn a_sign_in_token_signs_in_once_and_only_the_sign_in_it_names() {
        let keys = Keys::from_hex(KEY).unwrap();
        let t = seal(r#"{"signin":{"uid":"1","name":"x"},"exp":2000}"#, [16; 12]);
        assert!(keys.open_signin(&t, "s1", 1000).is_ok());
        assert_eq!(keys.open_signin(&format!(" {t}\n"), "s2", 1000).unwrap_err().to_string(), "Sign in again");
        let named = seal(r#"{"signin":{"uid":"1","name":"x"},"state":"s1","exp":2000}"#, [17; 12]);
        assert_eq!(keys.open_signin(&named, "s2", 1000).unwrap_err().to_string(), "Sign in again");
        assert!(keys.open_signin(&named, "s1", 1000).is_ok(), "refused for another, it is not used up");
        // Those no longer good are forgotten.
        let later = seal(r#"{"signin":{"uid":"1","name":"x"},"exp":3000}"#, [18; 12]);
        assert!(keys.open_signin(&later, "s1", 2001).is_ok());
        assert_eq!(crate::sync::lock(&keys.used).len(), 1);
    }

    #[test]
    fn a_kept_user_lasts_its_time_and_only_with_this_key() {
        let keys = Keys::from_hex(KEY).unwrap();
        let user = User { uid: "7656".into(), name: "x".into(), streamer: false };
        let cookie = keys.keep(&user, 1000);
        assert_eq!(keys.kept(&cookie, 1000 + SIGNED_IN_FOR), Some(user));
        assert_eq!(keys.kept(&cookie, 1001 + SIGNED_IN_FOR), None);
        assert_eq!(Keys::from_hex(&"ee".repeat(32)).unwrap().kept(&cookie, 1000), None);
        assert_eq!(keys.kept("not a cookie", 1000), None);
    }

    #[test]
    fn the_token_that_asks_who_someone_is_names_them_and_until_when() {
        let keys = Keys::from_hex(&"33".repeat(32)).unwrap();
        let token = keys.link_token("77", 1000);
        let plain = keys.unseal(&URL_SAFE_NO_PAD.decode(&token).unwrap()).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(claims, serde_json::json!({ "link": "77", "exp": 1060 }));
    }

    /// Cookies and the site's tokens outlive a change of the crypto crate.
    #[test]
    fn opens_a_token_sealed_by_aes_gcm_0_10() {
        let token = "ExMTExMTExMTExMTaGtrrCe1PqRMWgvZbWMzUnwoLt_Qdow6hb6SnTNtwVbPOeHyt5YIZGq5eVmLVYboMNEM4b3Z";
        let start = Keys::from_hex(KEY).unwrap().open(token, 1000).unwrap();
        assert_eq!(start.source, Source::Connect("1.2.3.4:27020".into()));
    }

    #[test]
    fn seals_and_unseals() {
        let keys = Keys::from_hex(KEY).unwrap();
        let a = keys.seal(b"secret");
        assert_ne!(a, keys.seal(b"secret"), "fresh nonce each time");
        assert_eq!(keys.unseal(&a).unwrap(), b"secret");
        assert!(Keys::from_hex(&"ee".repeat(32)).unwrap().unseal(&a).is_err());
    }

    #[test]
    fn refuses_expired_tampered_and_foreign_tokens() {
        let keys = Keys::from_hex(KEY).unwrap();
        let t = seal(r#"{"connect":"1.2.3.4:27020","exp":1000}"#, [1; 12]);
        assert!(keys.open(&t, 1001).unwrap_err().to_string().contains("expired"));
        let mut raw = URL_SAFE_NO_PAD.decode(&t).unwrap();
        raw[20] ^= 1;
        assert!(keys.open(&URL_SAFE_NO_PAD.encode(raw), 0).is_err());
        let other = Keys::from_hex(&"ff".repeat(32)).unwrap();
        assert!(other.open(&t, 0).is_err());
        assert!(keys.open("not a token", 0).is_err());
        for incomplete in [
            r#"{"exp":2000}"#,
            r#"{"connect":"1.2.3.4:27020"}"#,
            r#"{"connect":7,"exp":2000}"#,
            r#"{"connect":"1.2.3.4:27020","demo":1,"exp":2000}"#,
            r#"{"demo":"1","exp":2000}"#,
        ] {
            assert!(keys.open(&seal(incomplete, [2; 12]), 0).is_err(), "{incomplete}");
        }
        assert!(Keys::from_hex("abc").is_err());
        assert!(Keys::from_hex(&format!("é{}", "0".repeat(62))).is_err(), "non-ASCII, 64 bytes long");
    }

    #[test]
    fn sealed_data_too_short_to_be_any_is_refused_without_a_panic() {
        let keys = Keys::from_hex(KEY).unwrap();
        assert_eq!(keys.unseal(&keys.seal(b"")).unwrap(), b"", "just a nonce and a tag");
        for short in [&b""[..], b"short", &[0; NONCE_BYTES], &[0; NONCE_BYTES + TAG_BYTES - 1]] {
            assert_eq!(keys.unseal(short).unwrap_err().to_string(), "too short", "{} bytes", short.len());
        }
    }

    #[test]
    fn a_token_is_good_up_to_and_including_its_expiry() {
        let keys = Keys::from_hex(KEY).unwrap();
        let t = seal(r#"{"connect":"1.2.3.4:27020","exp":1000}"#, [3; 12]);
        assert!(keys.open(&t, 1000).is_ok());
        assert!(keys.open(&t, 1001).is_err());
    }
}
