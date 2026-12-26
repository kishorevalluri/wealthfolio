//! Fetch broker contract notes and NPS statements from Gmail over IMAP.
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
/// NPS statements come once a month, so a first fetch looks back a year.
const NPS_LOOKBACK_DAYS: u64 = 400;

/// Gmail search for contract-note mails; the broker's senders are added to it.
pub const DEFAULT_GMAIL_QUERY: &str = "has:attachment filename:pdf subject:\"contract note\"";

/// Brokers whose contract notes the app reads, and the Gmail sender filter
/// for each. One import goes into one account, so each fetch is per broker.
pub const GMAIL_BROKERS: &[(&str, &str)] = &[
    ("zerodha", "from:reportsmailer.zerodha.net"),
    ("upstox", "{from:transactions.upstox.com from:upstox.com}"),
    ("dhan", "from:dhan.co"),
];

/// Source id of the CRA's monthly NPS transaction statements. Their mails
/// are found with a search of their own ([`DEFAULT_NPS_QUERY`]), not the
/// contract-note search.
pub const NPS_SOURCE: &str = "nps";

/// Gmail search for NPS transaction statement mails.
pub const DEFAULT_NPS_QUERY: &str = "has:attachment filename:pdf NPS \"transaction statement\"";

fn is_nps_source(source: &str) -> bool {
    source.trim().eq_ignore_ascii_case(NPS_SOURCE)
}

fn broker_filter(broker: &str) -> Result<&'static str> {
    if is_nps_source(broker) {
        return Ok("");
    }
    GMAIL_BROKERS
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(broker.trim()))
        .map(|(_, filter)| *filter)
        .ok_or_else(|| invalid("Pick Zerodha, Upstox, Dhan or NPS statements"))
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
struct StoredGmailImport {
    email: String,
    app_password: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    nps_query: Option<String>,
    /// Last complete fetch, per broker id.
    #[serde(default)]
    last_fetched_on: BTreeMap<String, NaiveDate>,
}

impl std::fmt::Debug for StoredGmailImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredGmailImport")
            .field("email", &self.email)
            .field("app_password", &"<redacted>")
            .field("query", &self.query)
            .field("nps_query", &self.nps_query)
            .field("last_fetched_on", &self.last_fetched_on)
            .finish()
    }
}

/// What the frontend sees: never the password itself.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GmailImportSettings {
    pub email: Option<String>,
    pub has_password: bool,
    pub query: Option<String>,
    pub default_query: String,
    /// Search for NPS statement mails, if the user set one.
    pub nps_query: Option<String>,
    pub default_nps_query: String,
    /// Last complete fetch, per broker id.
    pub last_fetched_on: BTreeMap<String, NaiveDate>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailImportSettingsInput {
    pub email: String,
    /// `None` or blank keeps the saved password.
    #[serde(default)]
    pub app_password: Option<String>,
    /// `None` or blank uses [`DEFAULT_GMAIL_QUERY`].
    #[serde(default)]
    pub query: Option<String>,
    /// `None` or blank uses [`DEFAULT_NPS_QUERY`].
    #[serde(default)]
    pub nps_query: Option<String>,
}

impl std::fmt::Debug for GmailImportSettingsInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GmailImportSettingsInput")
            .field("email", &self.email)
            .field(
                "app_password",
                &self.app_password.as_ref().map(|_| "<redacted>"),
            )
            .field("query", &self.query)
            .field("nps_query", &self.nps_query)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GmailFetchRequest {
    /// `zerodha`, `upstox`, `dhan`, or `nps` for NPS statements.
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
    /// Record this with [`record_gmail_import`] once the notes are imported:
    /// today when every match was downloaded, otherwise the date of the
    /// newest downloaded mail, so the next fetch carries on from there.
    pub fetched_through: NaiveDate,
    pub attachments: Vec<GmailAttachment>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailImportRecord {
    pub broker: String,
    pub fetched_through: NaiveDate,
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::Validation(ValidationError::InvalidInput(msg.into()))
}

fn load(store: &dyn SecretStore) -> Result<Option<StoredGmailImport>> {
    match store.get_secret(GMAIL_IMPORT_SECRET_KEY)? {
        None => Ok(None),
        // Unreadable settings count as none, so saving again replaces them.
        Some(raw) => match serde_json::from_str(&raw) {
            Ok(stored) => Ok(Some(stored)),
            Err(_) => {
                log::warn!("Saved Gmail import settings are unreadable; ignoring them");
                Ok(None)
            }
        },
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
        nps_query: stored.as_ref().and_then(|s| s.nps_query.clone()),
        default_nps_query: DEFAULT_NPS_QUERY.to_string(),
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
    let nps_query = non_blank(input.nps_query);
    for q in query.iter().chain(nps_query.iter()) {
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
            nps_query,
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
    [
        query.trim(),
        broker_filter,
        &format!("after:{}", since.format("%Y/%m/%d")),
    ]
    .iter()
    .filter(|part| !part.is_empty())
    .copied()
    .collect::<Vec<_>>()
    .join(" ")
}

/// `UID SEARCH` argument: an IMAP quoted string around the Gmail search.
fn imap_search_command(gmail_query: &str) -> String {
    let escaped = gmail_query.replace('\\', "\\\\").replace('"', "\\\"");
    format!("X-GM-RAW \"{escaped}\"")
}

fn default_since(
    last_fetched_on: Option<NaiveDate>,
    today: NaiveDate,
    lookback_days: u64,
) -> NaiveDate {
    match last_fetched_on {
        // Gmail's after: is by day in Google's time zone; overlap one day.
        // Duplicates are caught by the import review.
        Some(d) => d.checked_sub_days(Days::new(1)).unwrap_or(d),
        None => today
            .checked_sub_days(Days::new(lookback_days))
            .unwrap_or(today),
    }
}

fn is_pdf_part(part: &mail_parser::MessagePart<'_>, name: Option<&str>) -> bool {
    part.is_content_type("application", "pdf")
        || name.is_some_and(|n| n.to_ascii_lowercase().ends_with(".pdf"))
}

/// PDF attachments of one raw RFC 822 message.
pub fn pdf_attachments_from_message(raw: &[u8]) -> Vec<GmailAttachment> {
    parse_message(raw).1
}

/// Date of one raw message (UTC day) and its PDF attachments.
fn parse_message(raw: &[u8]) -> (Option<NaiveDate>, Vec<GmailAttachment>) {
    let Some(message) = MessageParser::default().parse(raw) else {
        return (None, Vec::new());
    };
    let subject = message.subject().map(str::to_string);
    let received_at = message.date().map(|d| d.to_rfc3339());
    let day = received_at
        .as_deref()
        .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
        .map(|d| d.date_naive());
    let engine = base64::engine::general_purpose::STANDARD;
    let attachments = message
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
        .collect();
    (day, attachments)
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
) -> Result<(usize, usize, Option<NaiveDate>, Vec<GmailAttachment>)> {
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
    let mut newest: Option<NaiveDate> = None;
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
                let (day, found) = parse_message(body);
                newest = newest.max(day);
                attachments.extend(found);
            }
        }
    }
    Ok((found, uids.len(), newest, attachments))
}

/// Search Gmail and return contract-note PDFs. Saves nothing: the frontend
/// calls [`record_gmail_import`] after the notes are imported.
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
    let nps = is_nps_source(&broker);
    let lookback = if nps {
        NPS_LOOKBACK_DAYS
    } else {
        DEFAULT_LOOKBACK_DAYS
    };
    let since = request.since.unwrap_or_else(|| {
        default_since(
            stored.last_fetched_on.get(&broker).copied(),
            today,
            lookback,
        )
    });
    let query = if nps {
        stored.nps_query.as_deref().unwrap_or(DEFAULT_NPS_QUERY)
    } else {
        stored.query.as_deref().unwrap_or(DEFAULT_GMAIL_QUERY)
    };
    validate_query(query)?;
    let gmail_query = build_search(query, filter, since);

    let work = async {
        let mut session = connect(&stored.email, &stored.app_password).await?;
        let outcome = fetch_with_session(&mut session, &gmail_query).await;
        let _ = session.logout().await;
        outcome
    };
    let (found, fetched, newest, attachments) =
        tokio::time::timeout(FETCH_TIMEOUT, work)
            .await
            .map_err(|_| Error::Unexpected("Gmail took too long to answer".into()))??;

    let has_more = fetched < found;
    Ok(GmailFetchResult {
        since,
        messages_found: found,
        messages_fetched: fetched,
        has_more,
        fetched_through: fetched_through(has_more, newest, since, today),
        attachments,
    })
}

/// Where the next default fetch starts. With more mail left, the newest
/// downloaded mail's day (never before `since`, so a fetch always moves on).
fn fetched_through(
    has_more: bool,
    newest: Option<NaiveDate>,
    since: NaiveDate,
    today: NaiveDate,
) -> NaiveDate {
    if has_more {
        newest
            .map(|d| d.max(since).min(today))
            .unwrap_or(since)
            .checked_add_days(Days::new(1))
            .unwrap_or(today)
            .min(today)
    } else {
        today
    }
}

/// Remember how far a broker's notes were imported, for the next fetch.
pub fn record_gmail_import(store: &dyn SecretStore, record: GmailImportRecord) -> Result<()> {
    let broker = record.broker.trim().to_ascii_lowercase();
    broker_filter(&broker)?;
    let today = Utc::now().date_naive();
    let Some(mut stored) = load(store)? else {
        return Ok(());
    };
    let date = record.fetched_through.min(today);
    let entry = stored.last_fetched_on.entry(broker).or_insert(date);
    *entry = (*entry).max(date);
    save(store, &stored)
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
            nps_query: None,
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
    fn nps_statements_use_their_own_search() {
        let store = MemStore::default();
        let mut with_nps = input("me@gmail.com", Some("pw"));
        with_nps.nps_query = Some("  label:nps ".into());
        let view = save_gmail_import_settings(&store, with_nps).expect("save");
        assert_eq!(view.nps_query.as_deref(), Some("label:nps"));
        assert_eq!(view.default_nps_query, DEFAULT_NPS_QUERY);
        assert!(view.query.is_none());

        let since = NaiveDate::from_ymd_opt(2026, 12, 1).expect("date");
        let filter = broker_filter("NPS").expect("nps source");
        assert_eq!(
            build_search("label:nps", filter, since),
            "label:nps after:2026/12/01"
        );

        record_gmail_import(
            &store,
            GmailImportRecord {
                broker: "nps".into(),
                fetched_through: since,
            },
        )
        .expect("record");
        let view = get_gmail_import_settings(&store).expect("get");
        assert_eq!(view.last_fetched_on.get("nps"), Some(&since));

        // A first NPS fetch looks back about a year.
        let today = NaiveDate::from_ymd_opt(2026, 12, 20).expect("date");
        assert_eq!(
            default_since(None, today, NPS_LOOKBACK_DAYS),
            NaiveDate::from_ymd_opt(2025, 11, 15).expect("date")
        );
    }

    #[test]
    fn default_since_overlaps_last_fetch_by_a_day() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 20).expect("date");
        assert_eq!(
            default_since(Some(today), today, DEFAULT_LOOKBACK_DAYS),
            NaiveDate::from_ymd_opt(2026, 12, 19).expect("date")
        );
        assert_eq!(
            default_since(None, today, DEFAULT_LOOKBACK_DAYS),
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
    fn fetched_through_moves_forward_when_more_mail_is_left() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).expect("date");
        let today = d(12, 20);
        assert_eq!(
            fetched_through(false, Some(d(11, 2)), d(10, 1), today),
            today
        );
        // Next default fetch starts the day before this, at the newest mail's day.
        assert_eq!(
            fetched_through(true, Some(d(11, 2)), d(10, 1), today),
            d(11, 3)
        );
        assert_eq!(fetched_through(true, None, d(10, 1), today), d(10, 2));
        assert_eq!(
            default_since(Some(d(11, 3)), today, DEFAULT_LOOKBACK_DAYS),
            d(11, 2)
        );
    }

    #[test]
    fn record_keeps_the_latest_date_per_broker() {
        let store = MemStore::default();
        save_gmail_import_settings(&store, input("me@gmail.com", Some("pw"))).expect("save");
        let rec = |b: &str, m, day| GmailImportRecord {
            broker: b.into(),
            fetched_through: NaiveDate::from_ymd_opt(2026, m, day).expect("date"),
        };
        record_gmail_import(&store, rec("Zerodha", 11, 3)).expect("record");
        record_gmail_import(&store, rec("zerodha", 10, 1)).expect("record");
        assert!(record_gmail_import(&store, rec("groww", 10, 1)).is_err());
        let view = get_gmail_import_settings(&store).expect("get");
        assert_eq!(
            view.last_fetched_on.get("zerodha"),
            NaiveDate::from_ymd_opt(2026, 11, 3).as_ref()
        );
        assert!(!view.last_fetched_on.contains_key("upstox"));
    }

    #[test]
    fn unreadable_settings_can_be_replaced() {
        let store = MemStore::default();
        store
            .set_secret(GMAIL_IMPORT_SECRET_KEY, "{not json")
            .expect("set");
        assert!(!get_gmail_import_settings(&store).expect("get").has_password);
        save_gmail_import_settings(&store, input("me@gmail.com", Some("pw"))).expect("save");
        assert!(get_gmail_import_settings(&store).expect("get").has_password);
    }

    #[test]
    fn debug_output_hides_the_password() {
        let i = input("me@gmail.com", Some("secretpw"));
        assert!(!format!("{i:?}").contains("secretpw"));
        let s = StoredGmailImport {
            email: "me@gmail.com".into(),
            app_password: "secretpw".into(),
            ..Default::default()
        };
        assert!(!format!("{s:?}").contains("secretpw"));
    }

    #[test]
    fn unparseable_message_gives_nothing() {
        assert!(pdf_attachments_from_message(b"").is_empty());
    }
}
