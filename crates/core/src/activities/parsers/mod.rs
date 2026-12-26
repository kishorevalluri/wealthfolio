//! Statement and tradebook parsers module.
//!
//! Provides independent, modular parsers for specific statement formats:
//! - Broker contract notes: Zerodha, Upstox, Dhan (`contract_note`)
//! - CDSL e-CAS (`cdsl_cas`)
//! - CAMS / KFintech CAS (`cams_kfin_cas`)
//! - NSDL e-CAS (`nsdl_cas`)
//! - NPS transaction statements, yearly CSV and monthly PDF (`nps_statement`)
//! - Zerodha Kite (`zerodha_kite`)
//! - Generic table fallback (`generic_pdf`)

pub mod cams_kfin_cas;
pub mod cdsl_cas;
pub mod contract_note;
pub mod generic_pdf;
pub mod nps_statement;
pub mod nsdl_cas;
pub mod zerodha_kite;

pub use cams_kfin_cas::{is_cams_kfin_cas, parse_cams_kfin_cas};
pub use cdsl_cas::parse_cdsl_cas;
pub use contract_note::{is_contract_note, parse_contract_note};
pub use generic_pdf::parse_generic_pdf_table;
pub use nps_statement::{is_nps_statement, looks_like_nps_csv, parse_nps_statement};
pub use nsdl_cas::parse_nsdl_cas;
pub use zerodha_kite::parse_zerodha_tradebook;
