//! Fetch broker contract notes from Gmail over IMAP.
//!
//! The user saves their Gmail address and a Google app password; both live in
//! the secret store under [`GMAIL_IMPORT_SECRET_KEY`] and the password never
//! goes back to the frontend. A fetch searches All Mail with Gmail's own
//! search syntax (`X-GM-RAW`) and returns the PDF attachments. Nothing is
//! imported here: the frontend runs the PDFs through the usual contract-note
//! parser and import review.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use chrono::{Days, NaiveDate, Utc};
use futures::TryStreamExt;
use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};

use crate::errors::{Error, Result, ValidationError};
use crate::secrets::SecretStore;

/// Secret-store key for the saved Gmail settings (address, app password,
/// search, last fetch date). Reserved: the generic secrets API refuses it.
pub const GMAIL_IMPORT_SECRET_KEY: &str = "gmail_contract_notes_v1";

const IMAP_HOST: &str = "imap.gmail.com";
const IMAP_PORT: u16 = 993;
/// Whole fetch (connect, search, download) must finish within this.
const FETCH_TIMEOUT: Duration = Duration::from_secs(180);
/// Most messages downloaded in one fetch; the rest come on the next one.
pub const MAX_MESSAGES_PER_FETCH: usize = 150;
const FETCH_CHUNK: usize = 15;
/// First fetch without a saved date looks back this far.
const DEFAULT_LOOKBACK_DAYS: u64 = 60;

/// Gmail search for contract-note mails; the broker's senders are added to it.
pub const DEFAULT_GMAIL_QUERY: &str = "has:attachment filename:pdf subject:\"contract note\"";

/// Brokers whose contract notes the app reads, and the Gmail sender filter
/// for each. One import goes into one account, so each fetch is per broker.
pub const GMAIL_BROKERS: &[(&str, &str)] = &[
    ("zerodha", "from:reportsmailer.zerodha.net"),
    ("upstox", "{from:transactions.upstox.com from:upstox.com}"),
    ("dhan", "from:dhan.co"),
];

fn broker_filter(broker: &str) -> Result<&'static str> {
    GMAIL_BROKERS
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(broker.trim()))
        .map(|(_, filter)| *filter)
        .ok_or_else(|| invalid("Pick Zerodha, Upstox or Dhan"))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
struct StoredGmailImport {
    email: String,
    app_password: String,
    #[serde(default)]
    query: Option<String>,
    /// Last complete fetch, per broker id.
    #[serde(default)]
    last_fetched_on: BTreeMap<String, NaiveDate>,
}

/// What the frontend sees: never the password itself.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GmailImportSettings {
    pub email: Option<String>,
    pub has_password: bool,
    pub query: Option<String>,
    pub default_query: String,
    /// Last complete fetch, per broker id.
    pub last_fetched_on: BTreeMap<String, NaiveDate>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailImportSettingsInput {
    pub email: String,
    /// `None` or blank keeps the saved password.
    #[serde(default)]
    pub app_password: Option<String>,
    /// `None` or blank uses [`DEFAULT_GMAIL_QUERY`].
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GmailFetchRequest {
    /// `zerodha`, `upstox` or `dhan`.
    pub broker: String,
    /// Fetch mail on or after this date; defaults to the day before the last
    /// fetch, or 60 days back on the first run.
    #[serde(default)]
    pub since: Option<NaiveDate>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GmailAttachment {
    pub filename: String,
    pub subject: Option<String>,
    /// RFC 3339 date of the mail, when it has one.
    pub received_at: Option<String>,
    pub content_base64: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GmailFetchResult {
    pub since: NaiveDate,
    pub messages_found: usize,
    pub messages_fetched: usize,
    /// More mails matched than one fetch takes; fetch again to get the rest.
    pub has_more: bool,
    pub attachments: Vec<GmailAttachment>,
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::Validation(ValidationError::InvalidInput(msg.into()))
}

fn load(store: &dyn SecretStore) -> Result<Option<StoredGmailImport>> {
    match store.get_secret(GMAIL_IMPORT_SECRET_KEY)? {
        None => Ok(None),
        Some(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|_| Error::Secret("Saved Gmail settings are unreadable".into())),
    }
}

fn save(store: &dyn SecretStore, stored: &StoredGmailImport) -> Result<()> {
    let raw = serde_json::to_string(stored)
        .map_err(|e| Error::Unexpected(format!("Could not save Gmail settings: {e}")))?;
    store.set_secret(GMAIL_IMPORT_SECRET_KEY, &raw)
}

fn non_blank(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn get_gmail_import_settings(store: &dyn SecretStore) -> Result<GmailImportSettings> {
    let stored = load(store)?;
    Ok(GmailImportSettings {
        email: stored.as_ref().map(|s| s.email.clone()),
        has_password: stored.as_ref().is_some_and(|s| !s.app_password.is_empty()),
        query: stored.as_ref().and_then(|s| s.query.clone()),
        default_query: DEFAULT_GMAIL_QUERY.to_string(),
        last_fetched_on: stored.map(|s| s.last_fetched_on).unwrap_or_default(),
    })
}

pub fn save_gmail_import_settings(
    store: &dyn SecretStore,
    input: GmailImportSettingsInput,
) -> Result<GmailImportSettings> {
    let email = input.email.trim().to_string();
    if email.is_empty() || !email.contains('@') || email.chars().any(char::is_whitespace) {
        return Err(invalid("Enter your Gmail address"));
    }
    let existing = load(store)?;
    // Google shows app passwords in groups of four ("abcd efgh ijkl mnop").
    let new_password = non_blank(input.app_password)
        .map(|p| p.chars().filter(|c| !c.is_whitespace()).collect::<String>());
    let app_password = match (new_password, &existing) {
        (Some(p), _) => p,
        (None, Some(s)) if s.email.eq_ignore_ascii_case(&email) => s.app_password.clone(),
        (None, _) => return Err(invalid("Enter the app password")),
    };
    let query = non_blank(input.query);
    if let Some(q) = &query {
        validate_query(q)?;
    }
    let last_fetched_on = existing
        .filter(|s| s.email.eq_ignore_ascii_case(&email))
        .map(|s| s.last_fetched_on)
        .unwrap_or_default();
    save(
        store,
        &StoredGmailImport {
            email,
            app_password,
            query,
            last_fetched_on,
        },
    )?;
    get_gmail_import_settings(store)
}

pub fn delete_gmail_import_settings(store: &dyn SecretStore) -> Result<()> {
    store.delete_secret(GMAIL_IMPORT_SECRET_KEY)
}

fn validate_query(query: &str) -> Result<()> {
    if !query.is_ascii() || query.chars().any(|c| c.is_ascii_control()) {
        return Err(invalid(
            "The Gmail search can only use plain letters, digits and punctuation",
        ));
    }
    Ok(())
}

/// The Gmail search sent with `X-GM-RAW`, with the date filter added.
fn build_search(query: &str, broker_filter: &str, since: NaiveDate) -> String {
    format!(
        "{} {} after:{}",
        query.trim(),
        broker_filter,
        since.format("%Y/%m/%d")
    )
}

/// `UID SEARCH` argument: an IMAP quoted string around the Gmail search.
fn imap_search_command(gmail_query: &str) -> String {
    let escaped = gmail_query.replace('\\', "\\\\").replace('"', "\\\"");
    format!("X-GM-RAW \"{escaped}\"")
}

fn default_since(last_fetched_on: Option<NaiveDate>, today: NaiveDate) -> NaiveDate {
    match last_fetched_on {
        // Gmail's after: is by day in Google's time zone; overlap one day.
        // Duplicates are caught by the import review.
        Some(d) => d.checked_sub_days(Days::new(1)).unwrap_or(d),
        None => today
            .checked_sub_days(Days::new(DEFAULT_LOOKBACK_DAYS))
            .unwrap_or(today),
    }
}

fn is_pdf_part(part: &mail_parser::MessagePart<'_>, name: Option<&str>) -> bool {
    part.is_content_type("application", "pdf")
        || name.is_some_and(|n| n.to_ascii_lowercase().ends_with(".pdf"))
}

/// PDF attachments of one raw RFC 822 message.
pub fn pdf_attachments_from_message(raw: &[u8]) -> Vec<GmailAttachment> {
    let Some(message) = MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    let subject = message.subject().map(str::to_string);
    let received_at = message.date().map(|d| d.to_rfc3339());
    let engine = base64::engine::general_purpose::STANDARD;
    message
        .attachments()
        .enumerate()
        .filter_map(|(i, part)| {
            let name = part.attachment_name();
            if !is_pdf_part(&part, name) {
                return None;
            }
            let bytes = part.decoded();
            if bytes.is_empty() {
                return None;
            }
            let filename = name
                .map(str::to_string)
                .unwrap_or_else(|| format!("contract-note-{}.pdf", i + 1));
            Some(GmailAttachment {
                filename,
                subject: subject.clone(),
                received_at: received_at.clone(),
                content_base64: engine.encode(bytes.as_ref()),
            })
        })
        .collect()
}

type ImapStream = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

async fn connect(email: &str, password: &str) -> Result<async_imap::Session<ImapStream>> {
    use tokio_rustls::rustls;

    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| Error::Unexpected(format!("TLS setup failed: {e}")))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let server_name = rustls::pki_types::ServerName::try_from(IMAP_HOST)
        .map_err(|e| Error::Unexpected(format!("Bad host name: {e}")))?;

    let tcp = tokio::net::TcpStream::connect((IMAP_HOST, IMAP_PORT))
        .await
        .map_err(|e| Error::Unexpected(format!("Could not reach Gmail ({IMAP_HOST}): {e}")))?;
    let tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| Error::Unexpected(format!("Secure connection to Gmail failed: {e}")))?;

    let mut client = async_imap::Client::new(tls);
    // Read the server greeting before sending commands.
    client
        .read_response()
        .await
        .map_err(|e| Error::Unexpected(format!("Gmail did not answer: {e}")))?;
    client.login(email, password).await.map_err(|_| {
        invalid(
            "Gmail refused the sign-in. Check the address and that you used a Google app \
             password (not your normal password).",
        )
    })
}

/// Name of the "All Mail" folder; its display name depends on the account's
/// language, so look for the \All special-use flag.
async fn all_mail_folder(session: &mut async_imap::Session<ImapStream>) -> Result<String> {
    let names: Vec<_> = session
        .list(Some(""), Some("*"))
        .await
        .map_err(|e| Error::Unexpected(format!("Could not list Gmail folders: {e}")))?
        .try_collect()
        .await
        .map_err(|e| Error::Unexpected(format!("Could not list Gmail folders: {e}")))?;
    Ok(names
        .iter()
        .find(|n| {
            n.attributes()
                .iter()
                .any(|a| matches!(a, async_imap::types::NameAttribute::All))
        })
        .map(|n| n.name().to_string())
        .unwrap_or_else(|| "[Gmail]/All Mail".to_string()))
}

async fn fetch_with_session(
    session: &mut async_imap::Session<ImapStream>,
    gmail_query: &str,
) -> Result<(usize, usize, Vec<GmailAttachment>)> {
    let folder = all_mail_folder(session).await?;
    session
        .examine(&folder)
        .await
        .map_err(|e| Error::Unexpected(format!("Could not open {folder}: {e}")))?;
    let mut uids: Vec<u32> = session
        .uid_search(imap_search_command(gmail_query))
        .await
        .map_err(|e| Error::Unexpected(format!("Gmail search failed: {e}")))?
        .into_iter()
        .collect();
    uids.sort_unstable();
    let found = uids.len();
    uids.truncate(MAX_MESSAGES_PER_FETCH);

    let mut attachments = Vec::new();
    for chunk in uids.chunks(FETCH_CHUNK) {
        let set = chunk
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let messages: Vec<_> = session
            .uid_fetch(&set, "BODY.PEEK[]")
            .await
            .map_err(|e| Error::Unexpected(format!("Downloading mail failed: {e}")))?
            .try_collect()
            .await
            .map_err(|e| Error::Unexpected(format!("Downloading mail failed: {e}")))?;
        for message in &messages {
            if let Some(body) = message.body() {
                attachments.extend(pdf_attachments_from_message(body));
            }
        }
    }
    Ok((found, uids.len(), attachments))
}

/// Search Gmail and return contract-note PDFs. Updates the saved last fetch
/// date when every matching mail was downloaded.
pub async fn fetch_gmail_contract_notes(
    store: Arc<dyn SecretStore>,
    request: GmailFetchRequest,
) -> Result<GmailFetchResult> {
    let stored = load(store.as_ref())?
        .filter(|s| !s.app_password.is_empty())
        .ok_or_else(|| invalid("Save your Gmail address and app password first"))?;
    let broker = request.broker.trim().to_ascii_lowercase();
    let filter = broker_filter(&broker)?;
    let today = Utc::now().date_naive();
    let since = request
        .since
        .unwrap_or_else(|| default_since(stored.last_fetched_on.get(&broker).copied(), today));
    let query = stored.query.as_deref().unwrap_or(DEFAULT_GMAIL_QUERY);
    validate_query(query)?;
    let gmail_query = build_search(query, filter, since);

    let work = async {
        let mut session = connect(&stored.email, &stored.app_password).await?;
        let outcome = fetch_with_session(&mut session, &gmail_query).await;
        let _ = session.logout().await;
        outcome
    };
    let (found, fetched, attachments) = tokio::time::timeout(FETCH_TIMEOUT, work)
        .await
        .map_err(|_| Error::Unexpected("Gmail took too long to answer".into()))??;

    let has_more = fetched < found;
    if !has_more {
        // Re-read so a settings change during the fetch is kept.
        if let Some(mut current) = load(store.as_ref())? {
            if current.email.eq_ignore_ascii_case(&stored.email) {
                current.last_fetched_on.insert(broker, today);
                save(store.as_ref(), &current)?;
            }
        }
    }

    Ok(GmailFetchResult {
        since,
        messages_found: found,
        messages_fetched: fetched,
        has_more,
        attachments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemStore(Mutex<HashMap<String, String>>);

    impl SecretStore for MemStore {
        fn set_secret(&self, service: &str, secret: &str) -> Result<()> {
            self.0
                .lock()
                .expect("lock")
                .insert(service.into(), secret.into());
            Ok(())
        }
        fn get_secret(&self, service: &str) -> Result<Option<String>> {
            Ok(self.0.lock().expect("lock").get(service).cloned())
        }
        fn delete_secret(&self, service: &str) -> Result<()> {
            self.0.lock().expect("lock").remove(service);
            Ok(())
        }
    }

    fn input(email: &str, password: Option<&str>) -> GmailImportSettingsInput {
        GmailImportSettingsInput {
            email: email.into(),
            app_password: password.map(str::to_string),
            query: None,
        }
    }

    #[test]
    fn settings_never_return_the_password_and_keep_it_on_resave() {
        let store = MemStore::default();
        let view =
            save_gmail_import_settings(&store, input("me@gmail.com", Some("abcd efgh ijkl mnop")))
                .expect("save");
        assert!(view.has_password);
        assert_eq!(view.email.as_deref(), Some("me@gmail.com"));
        assert!(!serde_json::to_string(&view).expect("json").contains("abcd"));

        let stored = load(&store).expect("load").expect("stored");
        assert_eq!(stored.app_password, "abcdefghijklmnop");

        // Blank password keeps the saved one for the same address.
        save_gmail_import_settings(&store, input("Me@gmail.com", Some("  "))).expect("resave");
        assert_eq!(
            load(&store).expect("load").expect("stored").app_password,
            "abcdefghijklmnop"
        );
        // A different address needs its own password.
        assert!(save_gmail_import_settings(&store, input("other@gmail.com", None)).is_err());

        delete_gmail_import_settings(&store).expect("delete");
        assert!(!get_gmail_import_settings(&store).expect("get").has_password);
    }

    #[test]
    fn rejects_bad_address_and_non_ascii_query() {
        let store = MemStore::default();
        assert!(save_gmail_import_settings(&store, input("not-an-address", Some("x"))).is_err());
        let mut bad = input("me@gmail.com", Some("x"));
        bad.query = Some("from:zerodha ₹".into());
        assert!(save_gmail_import_settings(&store, bad).is_err());
    }

    #[test]
    fn search_command_quotes_gmail_query() {
        let since = NaiveDate::from_ymd_opt(2026, 12, 1).expect("date");
        let q = build_search(
            DEFAULT_GMAIL_QUERY,
            broker_filter("Upstox").expect("broker"),
            since,
        );
        assert!(q.ends_with("from:upstox.com} after:2026/12/01"));
        assert!(broker_filter("groww").is_err());
        let cmd = imap_search_command(&q);
        assert!(cmd.starts_with("X-GM-RAW \""));
        assert!(cmd.contains("subject:\\\"contract note\\\""));
        assert!(cmd.ends_with("after:2026/12/01\""));
    }

    #[test]
    fn default_since_overlaps_last_fetch_by_a_day() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 20).expect("date");
        assert_eq!(
            default_since(Some(today), today),
            NaiveDate::from_ymd_opt(2026, 12, 19).expect("date")
        );
        assert_eq!(
            default_since(None, today),
            NaiveDate::from_ymd_opt(2026, 10, 21).expect("date")
        );
    }

    #[test]
    fn extracts_only_pdf_attachments() {
        let pdf = b"%PDF-1.4 synthetic";
        let b64 = base64::engine::general_purpose::STANDARD.encode(pdf);
        let raw = format!(
            "From: Broker <no-reply@example.com>\r\n\
Subject: Combined Equity Contract Note for XX0000 - December 19, 2026\r\n\
Date: Fri, 19 Dec 2026 20:15:00 +0530\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain\r\n\
\r\n\
Please find attached.\r\n\
--b1\r\n\
Content-Type: application/octet-stream; name=\"CN_19122026.pdf\"\r\n\
Content-Disposition: attachment; filename=\"CN_19122026.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{b64}\r\n\
--b1\r\n\
Content-Type: image/png; name=\"logo.png\"\r\n\
Content-Disposition: attachment; filename=\"logo.png\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--b1--\r\n"
        );
        let found = pdf_attachments_from_message(raw.as_bytes());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].filename, "CN_19122026.pdf");
        assert!(found[0]
            .subject
            .as_deref()
            .is_some_and(|s| s.contains("Contract Note")));
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&found[0].content_base64)
                .expect("b64"),
            pdf
        );
        assert!(found[0]
            .received_at
            .as_deref()
            .is_some_and(|d| d.starts_with("2026-12-19")));
    }

    #[test]
    fn unparseable_message_gives_nothing() {
        assert!(pdf_attachments_from_message(b"").is_empty());
    }
}
