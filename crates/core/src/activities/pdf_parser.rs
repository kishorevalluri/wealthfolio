//! PDF parsing module for financial statements.
//!
//! Provides support for parsing password-protected and unencrypted PDF statements,
//! specifically Indian CAS statements (CAMS / KFintech mutual fund CAS, CDSL e-CAS, NSDL e-CAS).

use lopdf::Document;
use serde::{Deserialize, Serialize};

use crate::activities::csv_parser::{ParseConfig, ParsedCsvResult};
use crate::errors::{Error, ValidationError};
use crate::Result;

/// Type of detected Indian CAS statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StatementType {
    CamsCas,
    KfintechCas,
    CdslCas,
    NsdlCas,
    /// Upstox tradebook (.xlsx).
    UpstoxTradebook,
    /// A broker's contract note (Zerodha, Upstox, Dhan).
    ContractNote,
    /// An NPS transaction statement from the CRA (yearly CSV, monthly PDF).
    NpsStatement,
    Unknown,
}

impl StatementType {
    pub fn default_template_id(&self) -> Option<&'static str> {
        match self {
            StatementType::CamsCas | StatementType::KfintechCas => Some("system_cams_cas"),
            // NPS rows use the CDSL layout and NPS account key.
            StatementType::CdslCas | StatementType::NpsStatement => Some("system_cdsl_cas"),
            StatementType::NsdlCas => Some("system_nsdl_cas"),
            StatementType::UpstoxTradebook => Some(super::spreadsheet_parser::UPSTOX_TEMPLATE_ID),
            StatementType::ContractNote => Some(CONTRACT_NOTE_TEMPLATE_ID),
            StatementType::Unknown => None,
        }
    }
}

/// Import template for broker contract notes.
pub const CONTRACT_NOTE_TEMPLATE_ID: &str = "system_contract_note";

/// Result of parsing a PDF statement.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedPdfResult {
    /// Extracted tabular result compatible with CSV parsing result.
    pub parsed: ParsedCsvResult,
    /// Statement type detected from document text.
    pub statement_type: StatementType,
    /// Recommended template ID to auto-select in the wizard.
    pub recommended_template_id: Option<String>,
}

/// Helper to check if a PDF buffer appears encrypted.
pub fn is_pdf_encrypted(bytes: &[u8]) -> bool {
    // Quick heuristic: check if /Encrypt dictionary exists in PDF trailer / xref
    if let Ok(doc) = Document::load_mem(bytes) {
        doc.is_encrypted()
    } else {
        // If it failed to load, check raw bytes for /Encrypt marker
        bytes.windows(8).any(|window| window == b"/Encrypt")
    }
}

/// Helper to parse Adobe ToUnicode CMaps (bfchar and bfrange).
fn parse_to_unicode_cmap(content: &[u8]) -> std::collections::HashMap<u32, String> {
    let mut map = std::collections::HashMap::new();
    let text = String::from_utf8_lossy(content);

    let mut in_bfchar = false;
    let mut in_bfrange = false;

    for line in text.lines() {
        let l = line.trim();
        if l.contains("beginbfchar") {
            in_bfchar = true;
            continue;
        }
        if l.contains("endbfchar") {
            in_bfchar = false;
            continue;
        }
        if l.contains("beginbfrange") {
            in_bfrange = true;
            continue;
        }
        if l.contains("endbfrange") {
            in_bfrange = false;
            continue;
        }

        if in_bfchar {
            let parts: Vec<&str> = l
                .split('>')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if parts.len() >= 2 {
                if let (Some(src_hex), Some(dst_hex)) =
                    (parts[0].strip_prefix('<'), parts[1].strip_prefix('<'))
                {
                    if let Ok(src_code) = u32::from_str_radix(src_hex.trim(), 16) {
                        let dst_hex_clean = dst_hex.trim();
                        let mut u16_chars = Vec::new();
                        for chunk in dst_hex_clean.as_bytes().chunks(4) {
                            if let Ok(chunk_str) = std::str::from_utf8(chunk) {
                                if let Ok(cp) = u16::from_str_radix(chunk_str, 16) {
                                    u16_chars.push(cp);
                                }
                            }
                        }
                        if let Ok(decoded_str) = String::from_utf16(&u16_chars) {
                            map.insert(src_code, decoded_str);
                        }
                    }
                }
            }
        } else if in_bfrange {
            let parts: Vec<&str> = l
                .split('>')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if parts.len() >= 3 {
                if let (Some(s_hex), Some(e_hex), Some(dst_hex)) = (
                    parts[0].strip_prefix('<'),
                    parts[1].strip_prefix('<'),
                    parts[2].strip_prefix('<'),
                ) {
                    if let (Ok(start), Ok(end), Ok(dst_start)) = (
                        u32::from_str_radix(s_hex.trim(), 16),
                        u32::from_str_radix(e_hex.trim(), 16),
                        u32::from_str_radix(dst_hex.trim(), 16),
                    ) {
                        for code in start..=end {
                            let offset = code - start;
                            if let Some(c) = char::from_u32(dst_start + offset) {
                                map.insert(code, c.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

/// Extract text from a lopdf Document, recursing into Form XObjects and decoding Identity-H / ToUnicode fonts.
/// A 2-D affine transform `[a b c d e f]`, as PDF writes it.
type Matrix = [f64; 6];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` then `n`: a point maps by `m` first.
fn multiply(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn operand_f64(operands: &[lopdf::Object], index: usize) -> f64 {
    match operands.get(index) {
        Some(lopdf::Object::Integer(i)) => *i as f64,
        Some(lopdf::Object::Real(r)) => f64::from(*r),
        _ => 0.0,
    }
}

fn shown_text(encoding: &lopdf::Encoding, operands: &[lopdf::Object], out: &mut String) {
    for operand in operands {
        match operand {
            lopdf::Object::String(bytes, _) => {
                if let Ok(text) = Document::decode_text(encoding, bytes) {
                    out.push_str(&text);
                }
            }
            lopdf::Object::Array(items) => shown_text(encoding, items, out),
            lopdf::Object::Integer(i) if *i < -100 => out.push(' '),
            lopdf::Object::Real(r) if *r < -100.0 => out.push(' '),
            _ => {}
        }
    }
}

/// Glyph widths of a font, in thousandths of the font size, so the reader can
/// tell where a piece of text ends.
struct FontWidths {
    /// Type0 fonts show two-byte codes.
    two_byte: bool,
    first_char: u32,
    widths: Vec<f64>,
    cid_widths: std::collections::HashMap<u32, f64>,
    default_width: f64,
}

/// A space's width when a font gives none, in thousandths of the font size.
const DEFAULT_SPACE_WIDTH: f64 = 250.0;

impl FontWidths {
    fn of(doc: &Document, font: &lopdf::Dictionary) -> Option<FontWidths> {
        let number = |o: &lopdf::Object| match doc.dereference(o).map(|(_, o)| o) {
            Ok(lopdf::Object::Integer(i)) => Some(*i as f64),
            Ok(lopdf::Object::Real(r)) => Some(f64::from(*r)),
            _ => None,
        };
        let array = |d: &lopdf::Dictionary, key: &[u8]| -> Option<Vec<lopdf::Object>> {
            let o = d.get(key).ok()?;
            doc.dereference(o).ok()?.1.as_array().ok().cloned()
        };
        let subtype = font.get(b"Subtype").and_then(|o| o.as_name()).ok();
        // Type3 widths are in glyph space, not thousandths: ends stay unknown.
        if subtype == Some(b"Type3".as_slice()) {
            return None;
        }
        if subtype == Some(b"Type0".as_slice()) {
            // Only Identity-H maps each two-byte code straight to its CID.
            let identity = font.get(b"Encoding").and_then(|o| o.as_name()).ok()
                == Some(b"Identity-H".as_slice());
            if !identity {
                return None;
            }
            let descendant = array(font, b"DescendantFonts")?
                .first()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| o.as_dict().ok().cloned())?;
            let default_width = descendant
                .get(b"DW")
                .ok()
                .and_then(number)
                .unwrap_or(1000.0);
            let mut cid_widths = std::collections::HashMap::new();
            let w = array(&descendant, b"W").unwrap_or_default();
            let mut i = 0;
            // CIDs run to 0xFFFF; anything past that is a broken /W.
            const MAX_CID: u32 = 0xFFFF;
            while i < w.len() {
                let Some(first) = number(&w[i]) else { break };
                if !(0.0..=f64::from(MAX_CID)).contains(&first) {
                    break;
                }
                let first = first as u32;
                match w.get(i + 1).map(|o| doc.dereference(o).map(|(_, o)| o)) {
                    Some(Ok(lopdf::Object::Array(list))) => {
                        for (cid, width) in (first..=MAX_CID).zip(list.iter()) {
                            if let Some(width) = number(width) {
                                cid_widths.insert(cid, width);
                            }
                        }
                        i += 2;
                    }
                    Some(Ok(_)) => {
                        let (Some(last), Some(width)) =
                            (w.get(i + 1).and_then(number), w.get(i + 2).and_then(number))
                        else {
                            break;
                        };
                        let last = last.clamp(0.0, f64::from(MAX_CID)) as u32;
                        for cid in first..=last {
                            cid_widths.insert(cid, width);
                        }
                        i += 3;
                    }
                    _ => break,
                }
            }
            return Some(FontWidths {
                two_byte: true,
                first_char: 0,
                widths: Vec::new(),
                cid_widths,
                default_width,
            });
        }
        // Simple fonts: without /Widths (the standard 14) the ends stay unknown.
        let widths: Vec<f64> = array(font, b"Widths")?
            .iter()
            .map(|o| number(o).unwrap_or(0.0))
            .collect();
        let first_char = font.get(b"FirstChar").ok().and_then(number).unwrap_or(0.0) as u32;
        let default_width = font
            .get(b"FontDescriptor")
            .ok()
            .and_then(|o| doc.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok())
            .and_then(|d| d.get(b"MissingWidth").ok())
            .and_then(number)
            .unwrap_or(0.0);
        Some(FontWidths {
            two_byte: false,
            first_char,
            widths,
            cid_widths: std::collections::HashMap::new(),
            default_width,
        })
    }

    /// The width of a space in this font, in thousandths of the font size.
    fn space(&self) -> f64 {
        let width = if self.two_byte { 0.0 } else { self.width(32) };
        if width > 0.0 {
            width
        } else {
            DEFAULT_SPACE_WIDTH
        }
    }

    fn width(&self, code: u32) -> f64 {
        if self.two_byte {
            return self
                .cid_widths
                .get(&code)
                .copied()
                .unwrap_or(self.default_width);
        }
        code.checked_sub(self.first_char)
            .and_then(|i| self.widths.get(i as usize))
            .copied()
            .unwrap_or(self.default_width)
    }
}

/// Text state that decides how far shown text moves along its line.
#[derive(Clone)]
struct TextSpacing {
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    scale: f64,
}

/// How far `operands` (a Tj string or TJ array) move the text position, in
/// text space units.
fn shown_advance(widths: &FontWidths, spacing: &TextSpacing, operands: &[lopdf::Object]) -> f64 {
    let mut advance = 0.0;
    for operand in operands {
        match operand {
            lopdf::Object::String(bytes, _) => {
                let codes: Vec<u32> = if widths.two_byte {
                    bytes
                        .chunks(2)
                        .map(|c| (u32::from(c[0]) << 8) | u32::from(*c.get(1).unwrap_or(&0)))
                        .collect()
                } else {
                    bytes.iter().map(|&b| u32::from(b)).collect()
                };
                for code in codes {
                    let word = if !widths.two_byte && code == 32 {
                        spacing.word_spacing
                    } else {
                        0.0
                    };
                    advance +=
                        (widths.width(code) / 1000.0 * spacing.size + spacing.char_spacing + word)
                            * spacing.scale;
                }
            }
            lopdf::Object::Array(items) => advance += shown_advance(widths, spacing, items),
            lopdf::Object::Integer(i) => {
                advance -= *i as f64 / 1000.0 * spacing.size * spacing.scale
            }
            lopdf::Object::Real(r) => {
                advance -= f64::from(*r) / 1000.0 * spacing.size * spacing.scale
            }
            _ => {}
        }
    }
    advance
}

/// One piece of text where the page draws it.
struct Piece {
    y: f64,
    x: f64,
    /// Where the text ends, when the font's widths are known.
    end: Option<f64>,
    /// The font's height on the page.
    height: f64,
    /// A space's width on the page, when the font's widths are known.
    space: f64,
    text: String,
}

/// Join a line's pieces, left to right. Statements re-saved by macOS Preview
/// (and some generators) draw a word in several pieces ("INF" "209" "K"...),
/// so pieces that touch are joined as they are; a space goes only where the
/// page leaves a gap, or where the text itself has one.
fn join_line(mut cells: Vec<Piece>) -> String {
    cells.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut line = String::new();
    let mut previous: Option<&Piece> = None;
    // A piece that is only a space (Tj(" ")) still separates its neighbours.
    let mut pending_space = false;
    for cell in &cells {
        let text = cell.text.trim();
        if text.is_empty() {
            pending_space = true;
            continue;
        }
        if let Some(prev) = previous {
            let touching = prev.end.is_some_and(|end| {
                let gap = cell.x - end;
                // Under half a space apart, and not drawn over the last piece
                // (a fake-bold copy drawn slightly to the right).
                gap < 0.5 * prev.space.min(cell.space) && gap >= -0.1 * prev.height.max(cell.height)
            });
            let spaced = pending_space
                || prev.text.ends_with(char::is_whitespace)
                || cell.text.starts_with(char::is_whitespace);
            if !touching || spaced {
                line.push(' ');
            }
        }
        line.push_str(text);
        previous = Some(cell);
        pending_space = false;
    }
    line
}

/// Every string the pages show, one a line, in the order the content streams
/// draw them. A string that shows nothing (the CRA draws a blank table cell
/// as `()`) gives a line of its own (a string of only spaces is left out), [`BLANK_CELL`](crate::activities::parsers::nps_statement::BLANK_CELL),
/// so a table's columns stay in step.
fn extract_shown_strings(doc: &Document) -> String {
    use crate::activities::parsers::nps_statement::BLANK_CELL;
    let mut out = String::new();
    for &page_id in doc.get_pages().values() {
        let fonts = doc.get_page_fonts(page_id).unwrap_or_default();
        let encodings: std::collections::BTreeMap<Vec<u8>, lopdf::Encoding> = fonts
            .iter()
            .filter_map(|(name, font)| font.get_font_encoding(doc).ok().map(|e| (name.clone(), e)))
            .collect();
        let Ok(content) = lopdf::content::Content::decode(&doc.get_page_content(page_id)) else {
            continue;
        };
        let mut font: Option<Vec<u8>> = None;
        for op in &content.operations {
            let ops = &op.operands;
            match op.operator.as_str() {
                "Tf" => {
                    font = ops
                        .first()
                        .and_then(|o| o.as_name().ok())
                        .map(<[u8]>::to_vec);
                }
                "Tj" | "TJ" | "'" | "\"" => {
                    let Some(encoding) = font.as_ref().and_then(|f| encodings.get(f)) else {
                        continue;
                    };
                    let shown = match op.operator.as_str() {
                        "\"" => ops.get(2).map(std::slice::from_ref).unwrap_or(&[]),
                        "'" => ops.first().map(std::slice::from_ref).unwrap_or(&[]),
                        _ => ops.as_slice(),
                    };
                    let mut text = String::new();
                    shown_text(encoding, shown, &mut text);
                    if text.is_empty() {
                        // `()`: a blank cell.
                        out.push_str(BLANK_CELL);
                    } else if text.trim().is_empty() {
                        // Only spaces: a separator, not a cell.
                        continue;
                    } else {
                        out.push_str(text.trim());
                    }
                    out.push('\n');
                }
                _ => {}
            }
        }
    }
    out
}

/// Text of each page in reading order: every piece of text where the page
/// draws it, grouped into lines from the top of the page down and left to
/// right within a line. Some statements (KFintech's CAS) draw a page's
/// transaction table before the headings above it, so the order the content
/// stream gives does not say which scheme a row belongs to.
fn extract_positioned_text(doc: &Document) -> String {
    let mut out = String::new();
    for &page_id in doc.get_pages().values() {
        let fonts = doc.get_page_fonts(page_id).unwrap_or_default();
        let encodings: std::collections::BTreeMap<Vec<u8>, lopdf::Encoding> = fonts
            .iter()
            .filter_map(|(name, font)| font.get_font_encoding(doc).ok().map(|e| (name.clone(), e)))
            .collect();
        let font_widths: std::collections::BTreeMap<Vec<u8>, FontWidths> = fonts
            .iter()
            .filter_map(|(name, font)| FontWidths::of(doc, font).map(|w| (name.clone(), w)))
            .collect();
        let Ok(content) = lopdf::content::Content::decode(&doc.get_page_content(page_id)) else {
            continue;
        };
        let mut pieces: Vec<Piece> = Vec::new();
        let mut ctm = IDENTITY;
        let mut stack: Vec<(Matrix, Option<Vec<u8>>, TextSpacing)> = Vec::new();
        let mut tm = IDENTITY;
        let mut tlm = IDENTITY;
        let mut leading = 0.0;
        let mut font: Option<Vec<u8>> = None;
        let mut spacing = TextSpacing {
            size: 1.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
        };
        for op in &content.operations {
            let ops = &op.operands;
            match op.operator.as_str() {
                "q" => stack.push((ctm, font.clone(), spacing.clone())),
                "Q" => {
                    if let Some((saved_ctm, saved_font, saved_spacing)) = stack.pop() {
                        ctm = saved_ctm;
                        font = saved_font;
                        spacing = saved_spacing;
                    } else {
                        ctm = IDENTITY;
                    }
                }
                "cm" => {
                    let m = [
                        operand_f64(ops, 0),
                        operand_f64(ops, 1),
                        operand_f64(ops, 2),
                        operand_f64(ops, 3),
                        operand_f64(ops, 4),
                        operand_f64(ops, 5),
                    ];
                    ctm = multiply(&m, &ctm);
                }
                "BT" => {
                    tm = IDENTITY;
                    tlm = IDENTITY;
                }
                "Tm" => {
                    tlm = [
                        operand_f64(ops, 0),
                        operand_f64(ops, 1),
                        operand_f64(ops, 2),
                        operand_f64(ops, 3),
                        operand_f64(ops, 4),
                        operand_f64(ops, 5),
                    ];
                    tm = tlm;
                }
                "Td" | "TD" => {
                    let (tx, ty) = (operand_f64(ops, 0), operand_f64(ops, 1));
                    if op.operator == "TD" {
                        leading = -ty;
                    }
                    tlm = multiply(&[1.0, 0.0, 0.0, 1.0, tx, ty], &tlm);
                    tm = tlm;
                }
                "TL" => leading = operand_f64(ops, 0),
                "T*" => {
                    tlm = multiply(&[1.0, 0.0, 0.0, 1.0, 0.0, -leading], &tlm);
                    tm = tlm;
                }
                "Tf" => {
                    font = ops
                        .first()
                        .and_then(|o| o.as_name().ok())
                        .map(<[u8]>::to_vec);
                    spacing.size = operand_f64(ops, 1);
                }
                "Tc" => spacing.char_spacing = operand_f64(ops, 0),
                "Tw" => spacing.word_spacing = operand_f64(ops, 0),
                "Tz" => spacing.scale = operand_f64(ops, 0) / 100.0,
                "Tj" | "TJ" | "'" | "\"" => {
                    if op.operator != "Tj" && op.operator != "TJ" {
                        tlm = multiply(&[1.0, 0.0, 0.0, 1.0, 0.0, -leading], &tlm);
                        tm = tlm;
                    }
                    if op.operator == "\"" {
                        spacing.word_spacing = operand_f64(ops, 0);
                        spacing.char_spacing = operand_f64(ops, 1);
                    }
                    let Some(encoding) = font.as_ref().and_then(|f| encodings.get(f)) else {
                        continue;
                    };
                    let shown = if op.operator == "\"" {
                        ops.get(2).map(std::slice::from_ref).unwrap_or(&[])
                    } else if op.operator == "'" {
                        ops.first().map(std::slice::from_ref).unwrap_or(&[])
                    } else {
                        ops.as_slice()
                    };
                    let widths = font.as_ref().and_then(|f| font_widths.get(f));
                    let advance = widths.map(|w| shown_advance(w, &spacing, shown));
                    let mut text = String::new();
                    shown_text(encoding, shown, &mut text);
                    let at = multiply(&tm, &ctm);
                    if let Some(advance) = advance {
                        // Later text in the same block starts where this ends.
                        tm = multiply(&[1.0, 0.0, 0.0, 1.0, advance, 0.0], &tm);
                    }
                    // A piece that is only a space is kept: it separates words.
                    if text.is_empty() {
                        continue;
                    }
                    let end = advance.map(|a| at[4] + a * at[0]);
                    let height = (spacing.size * at[2].hypot(at[3])).abs();
                    let space_width = widths.map_or(DEFAULT_SPACE_WIDTH, FontWidths::space);
                    let space =
                        (space_width / 1000.0 * spacing.size * spacing.scale * at[0].hypot(at[1]))
                            .abs();
                    pieces.push(Piece {
                        y: at[5],
                        x: at[4],
                        end,
                        height,
                        space,
                        text,
                    });
                }
                _ => {}
            }
        }
        // Top of the page first, then left to right.
        pieces.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x.total_cmp(&b.x)));
        let mut lines: Vec<(f64, Vec<Piece>)> = Vec::new();
        for piece in pieces {
            match lines.last_mut() {
                Some((line_y, cells)) if (*line_y - piece.y).abs() <= 2.5 => cells.push(piece),
                _ => lines.push((piece.y, vec![piece])),
            }
        }
        for (_, cells) in lines {
            out.push_str(&join_line(cells));
            out.push('\n');
        }
    }
    out
}

fn extract_text_from_document(doc: &Document) -> String {
    let mut full_text = String::new();
    let pages = doc.get_pages();

    for (page_num, &page_id) in pages.iter() {
        let mut page_text = String::new();

        // 1. Try built-in extract_text for standard content streams
        if let Ok(t) = doc.extract_text(&[*page_num]) {
            if !t.trim().is_empty() {
                page_text.push_str(&t);
                if !page_text.ends_with('\n') {
                    page_text.push('\n');
                }
            }
        }

        // 2. Extract from Form XObjects (crucial for iText / modern Indian CAS statements like CDSL)
        // Check page resources for XObjects
        let mut form_xobject_ids = Vec::new();
        if let Ok((res_dict_opt, res_ids)) = doc.get_page_resources(page_id) {
            let mut all_res_dicts = Vec::new();
            if let Some(d) = res_dict_opt {
                all_res_dicts.push(d);
            }
            for rid in res_ids {
                if let Ok(d) = doc.get_dictionary(rid) {
                    all_res_dicts.push(d);
                }
            }

            for resources_dict in all_res_dicts {
                if let Ok(xobjects) = resources_dict.get(b"XObject").and_then(|o| o.as_dict()) {
                    for (_name, obj) in xobjects.iter() {
                        if let Ok(xobj_id) = obj.as_reference() {
                            if let Ok(stream) = doc.get_object(xobj_id).and_then(|o| o.as_stream())
                            {
                                if let Ok(subtype) =
                                    stream.dict.get(b"Subtype").and_then(|o| o.as_name())
                                {
                                    if subtype == b"Form" {
                                        form_xobject_ids.push(xobj_id);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        for xobj_id in form_xobject_ids {
            if let Ok(xobj_stream) = doc.get_object(xobj_id).and_then(|o| o.as_stream()) {
                // Get fonts for this Form XObject
                let mut font_cmaps: std::collections::HashMap<
                    Vec<u8>,
                    std::collections::HashMap<u32, String>,
                > = std::collections::HashMap::new();

                let res_dict = if let Ok(res_id) = xobj_stream
                    .dict
                    .get(b"Resources")
                    .and_then(|o| o.as_reference())
                {
                    doc.get_dictionary(res_id).ok()
                } else {
                    xobj_stream
                        .dict
                        .get(b"Resources")
                        .and_then(|o| o.as_dict())
                        .ok()
                };

                if let Some(res_dict) = res_dict {
                    if let Ok(font_dict) = res_dict.get(b"Font").and_then(|o| o.as_dict()) {
                        for (font_name, font_ref) in font_dict.iter() {
                            if let Ok(f_id) = font_ref.as_reference() {
                                if let Ok(f_dict) = doc.get_dictionary(f_id) {
                                    if let Ok(to_unicode_id) =
                                        f_dict.get(b"ToUnicode").and_then(|o| o.as_reference())
                                    {
                                        if let Ok(tu_stream) = doc
                                            .get_object(to_unicode_id)
                                            .and_then(|o| o.as_stream())
                                        {
                                            let mut tu_s = tu_stream.clone();
                                            let _ = tu_s.decompress();
                                            let cmap = parse_to_unicode_cmap(&tu_s.content);
                                            font_cmaps.insert(font_name.clone(), cmap);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let mut s = xobj_stream.clone();
                let _ = s.decompress();
                if let Ok(form_content) = lopdf::content::Content::decode(&s.content) {
                    let mut current_font: Option<Vec<u8>> = None;
                    let empty_map = std::collections::HashMap::new();

                    for op in form_content.operations.iter() {
                        match op.operator.as_str() {
                            "Tf" => {
                                if let Some(font_name) =
                                    op.operands.first().and_then(|o| o.as_name().ok())
                                {
                                    current_font = Some(font_name.to_vec());
                                }
                            }
                            "TJ" => {
                                let cmap = current_font
                                    .as_ref()
                                    .and_then(|f| font_cmaps.get(f))
                                    .unwrap_or(&empty_map);
                                if let Some(lopdf::Object::Array(arr)) = op.operands.first() {
                                    for item in arr {
                                        match item {
                                            lopdf::Object::String(bytes, _) => {
                                                if !cmap.is_empty() {
                                                    for chunk in bytes.chunks(2) {
                                                        let cid = if chunk.len() == 2 {
                                                            ((chunk[0] as u32) << 8)
                                                                | (chunk[1] as u32)
                                                        } else {
                                                            chunk[0] as u32
                                                        };
                                                        if let Some(ch) = cmap.get(&cid) {
                                                            page_text.push_str(ch);
                                                        }
                                                    }
                                                } else {
                                                    page_text
                                                        .push_str(&String::from_utf8_lossy(bytes));
                                                }
                                            }
                                            lopdf::Object::Integer(i) if *i < -100 => {
                                                page_text.push(' ');
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            "Tj" => {
                                let cmap = current_font
                                    .as_ref()
                                    .and_then(|f| font_cmaps.get(f))
                                    .unwrap_or(&empty_map);
                                if let Some(lopdf::Object::String(bytes, _)) = op.operands.first() {
                                    if !cmap.is_empty() {
                                        for chunk in bytes.chunks(2) {
                                            let cid = if chunk.len() == 2 {
                                                ((chunk[0] as u32) << 8) | (chunk[1] as u32)
                                            } else {
                                                chunk[0] as u32
                                            };
                                            if let Some(ch) = cmap.get(&cid) {
                                                page_text.push_str(ch);
                                            }
                                        }
                                    } else {
                                        page_text.push_str(&String::from_utf8_lossy(bytes));
                                    }
                                }
                            }
                            "ET" | "T*" if !page_text.ends_with('\n') => {
                                page_text.push('\n');
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        if !page_text.trim().is_empty() {
            full_text.push_str(&page_text);
            if !full_text.ends_with('\n') {
                full_text.push('\n');
            }
        }
    }

    full_text
}

/// Parse a PDF document into a tabular format.
pub fn parse_pdf(content: &[u8], password: Option<&str>) -> Result<ParsedPdfResult> {
    // The CRA's yearly NPS statement is a CSV; it is read here, not by the
    // CSV importer, because its rows need the statement reader.
    if crate::activities::parsers::looks_like_nps_csv(content) {
        return nps_csv_result(content);
    }
    // Broker reports also come as spreadsheets; they share this entry point.
    if super::spreadsheet_parser::looks_like_spreadsheet(content) {
        return super::spreadsheet_parser::parse_spreadsheet(content);
    }
    let pwd = password.unwrap_or("").trim();

    // 1. Try loading with password first if provided
    let doc = if !pwd.is_empty() {
        let loaded =
            Document::load_mem_with_options(content, lopdf::LoadOptions::with_password(pwd))
                .ok()
                .or_else(|| {
                    if pwd.chars().any(|c| c.is_ascii_lowercase()) {
                        let upper = pwd.to_uppercase();
                        Document::load_mem_with_options(
                            content,
                            lopdf::LoadOptions::with_password(&upper),
                        )
                        .ok()
                    } else {
                        None
                    }
                });

        match loaded {
            Some(d) => d,
            None => {
                // If load_mem_with_options failed, attempt standard load_mem + decrypt
                let mut d = Document::load_mem(content).map_err(|e| {
                    Error::Validation(ValidationError::InvalidInput(format!(
                        "Failed to open PDF: {}",
                        e
                    )))
                })?;
                if d.is_encrypted() {
                    let decrypt_res = d.decrypt(pwd).or_else(|orig_err| {
                        if pwd.chars().any(|c| c.is_ascii_lowercase()) {
                            let upper = pwd.to_uppercase();
                            d.decrypt(&upper).map_err(|_| orig_err)
                        } else {
                            Err(orig_err)
                        }
                    });
                    decrypt_res.map_err(|e| {
                        Error::Validation(ValidationError::InvalidInput(format!(
                            "Failed to decrypt PDF (wrong password or unsupported encryption: {})",
                            e
                        )))
                    })?;
                }
                d
            }
        }
    } else {
        // No password provided: check if the PDF is encrypted first!
        if is_pdf_encrypted(content) {
            return Err(Error::Validation(ValidationError::InvalidInput(
                "PDF is password-protected. Please provide a password.".to_string(),
            )));
        }

        let d = Document::load_mem(content).map_err(|e| {
            Error::Validation(ValidationError::InvalidInput(format!(
                "Failed to open PDF: {}",
                e
            )))
        })?;

        if d.is_encrypted() {
            return Err(Error::Validation(ValidationError::InvalidInput(
                "PDF is password-protected. Please provide a password.".to_string(),
            )));
        }

        d
    };

    // Extract text from all pages and Form XObjects
    let full_text = extract_text_from_document(&doc);

    if full_text.trim().is_empty() {
        return Err(Error::Validation(ValidationError::InvalidInput(
            "Could not extract readable text from PDF. The PDF may be scanned/image-based."
                .to_string(),
        )));
    }

    let statement_type = detect_statement_type(&full_text);
    // CAMS / KFintech statements are read in page order, by position.
    let full_text = match statement_type {
        StatementType::CamsCas | StatementType::KfintechCas => {
            let positioned = extract_positioned_text(&doc);
            if positioned.trim().is_empty() {
                full_text
            } else {
                positioned
            }
        }
        // The CRA's older monthly layout (schemes side by side) needs its
        // blank cells to tell which scheme a number belongs to.
        StatementType::NpsStatement
            if crate::activities::parsers::nps_statement::is_side_by_side_layout(&full_text) =>
        {
            let shown = extract_shown_strings(&doc);
            if crate::activities::parsers::nps_statement::is_side_by_side_layout(&shown) {
                shown
            } else {
                full_text
            }
        }
        _ => full_text,
    };

    let (headers, rows) = match statement_type {
        StatementType::CamsCas | StatementType::KfintechCas => {
            crate::activities::parsers::parse_cams_kfin_cas(&full_text)
        }
        StatementType::CdslCas => crate::activities::parsers::parse_cdsl_cas(&full_text),
        StatementType::NsdlCas => crate::activities::parsers::parse_nsdl_cas(&full_text),
        StatementType::ContractNote => crate::activities::parsers::parse_contract_note(&full_text),
        StatementType::NpsStatement => {
            // A row that can't be split into the schemes' columns would leave
            // units that don't add up: say which, rather than import the rest.
            let unread =
                crate::activities::parsers::nps_statement::side_by_side_unread_rows(&full_text);
            if !unread.is_empty() {
                return Err(Error::Validation(ValidationError::InvalidInput(format!(
                    "Some rows of this NPS statement could not be read: {}. Nothing was imported from it, so its units don't come out wrong.",
                    unread.join("; ")
                ))));
            }
            crate::activities::parsers::parse_nps_statement(&full_text, false)
        }
        StatementType::UpstoxTradebook | StatementType::Unknown => {
            crate::activities::parsers::parse_generic_pdf_table(&full_text)
        }
    };

    if rows.is_empty() && statement_type == StatementType::NpsStatement {
        return Err(nps_nothing_read());
    }

    // A mutual fund statement read as empty would show an empty import with
    // no hint of why.
    if rows.is_empty()
        && matches!(
            statement_type,
            StatementType::CamsCas | StatementType::KfintechCas
        )
    {
        return Err(Error::Validation(ValidationError::InvalidInput(
            "This looks like a CAMS / KFintech mutual fund statement, but no transactions could be read from it. Download a fresh detailed statement (with transactions) from CAMS or KFintech and import that file as it is.".to_string(),
        )));
    }

    Ok(statement_result(statement_type, headers, rows))
}

/// An NPS statement CSV, read like the monthly PDF.
fn nps_csv_result(content: &[u8]) -> Result<ParsedPdfResult> {
    let text = String::from_utf8_lossy(content);
    let (headers, rows) = crate::activities::parsers::parse_nps_statement(&text, true);
    if rows.is_empty() {
        return Err(nps_nothing_read());
    }
    Ok(statement_result(StatementType::NpsStatement, headers, rows))
}

fn nps_nothing_read() -> Error {
    Error::Validation(ValidationError::InvalidInput(
        "This looks like an NPS transaction statement, but no transactions could be read from it. Import the statement PDF or CSV as the CRA sent it.".to_string(),
    ))
}

fn statement_result(
    statement_type: StatementType,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
) -> ParsedPdfResult {
    let recommended_template_id = statement_type.default_template_id().map(|s| s.to_string());

    let row_count = rows.len();
    ParsedPdfResult {
        parsed: ParsedCsvResult {
            headers,
            rows,
            detected_config: ParseConfig {
                delimiter: Some(",".to_string()),
                date_format: Some("auto".to_string()),
                decimal_separator: Some(".".to_string()),
                thousands_separator: Some(",".to_string()),
                has_header_row: Some(true),
                ..Default::default()
            },
            errors: Vec::new(),
            row_count,
        },
        statement_type,
        recommended_template_id,
    }
}

/// Detect the Indian statement type from the extracted text.
fn detect_statement_type(text: &str) -> StatementType {
    let lower = text.to_lowercase();

    // A contract note can name its depository (Dhan's says CDSL), so it is
    // recognised before the depository statements.
    if crate::activities::parsers::is_contract_note(text) {
        return StatementType::ContractNote;
    }

    // The NPS statement names the CRA (Protean, formerly NSDL e-Gov), so it
    // is recognised before the depository statements.
    if crate::activities::parsers::is_nps_statement(text) {
        return StatementType::NpsStatement;
    }

    // A CAMS / KFintech CAS names the depositories too (demat folios), but
    // only it lists each scheme's opening unit balance.
    if crate::activities::parsers::is_cams_kfin_cas(text) {
        return if lower.contains("cams") {
            StatementType::CamsCas
        } else {
            StatementType::KfintechCas
        };
    }

    // CDSL e-CAS often lists MF holdings with "RTA : CAMS" or "RTA : KFINTECH",
    // so CDSL and NSDL headers must take precedence over CAMS/KFintech!
    if lower.contains("central depository services")
        || lower.contains("cdsl")
        || lower.contains("bo id")
        || (lower.contains("e-cas") && lower.contains("cdsl"))
    {
        return StatementType::CdslCas;
    }

    if lower.contains("national securities depository")
        || lower.contains("nsdl")
        || (lower.contains("client id") && lower.contains("depository"))
    {
        return StatementType::NsdlCas;
    }

    if lower.contains("cams")
        && (lower.contains("consolidated account statement")
            || lower.contains("folio no")
            || lower.contains("camsonline"))
    {
        return StatementType::CamsCas;
    }

    if lower.contains("kfintech")
        || lower.contains("karvy")
        || (lower.contains("consolidated account statement") && lower.contains("kfin technologies"))
    {
        return StatementType::KfintechCas;
    }

    // Secondary check if "Consolidated Account Statement" with MF terms
    if lower.contains("consolidated account statement") && lower.contains("nav") {
        return StatementType::CamsCas;
    }

    StatementType::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nps_statements_are_not_read_as_depository_statements() {
        // The CRA's statement mentions Protean (formerly NSDL e-Gov).
        let text = "NPS TRANSACTION STATEMENT\nNPS Transaction Statement for Tier I Account\nPRAN\n999900001111\nKindly refer https://www.npscra.nsdl.co.in for charges";
        assert_eq!(detect_statement_type(text), StatementType::NpsStatement);
        assert_eq!(
            StatementType::NpsStatement.default_template_id(),
            Some("system_cdsl_cas")
        );
    }

    #[test]
    fn test_detect_statement_type() {
        let cams_text = "Consolidated Account Statement
CAMS Online Services
Folio No: 123456/78
NAV: 45.2";
        assert_eq!(detect_statement_type(cams_text), StatementType::CamsCas);

        let cdsl_text = "Central Depository Services (India) Limited
BO ID: 1208160012345678
e-CAS Statement";
        assert_eq!(detect_statement_type(cdsl_text), StatementType::CdslCas);

        let nsdl_text = "National Securities Depository Limited
Client ID: 10023456
Transaction Statement";
        assert_eq!(detect_statement_type(nsdl_text), StatementType::NsdlCas);

        // Dhan's contract notes name its CDSL depository participant.
        let note_text = "Contract Note No: 4300001 Trade Date: 18-05-2026
Depository Participant of CDSL.: IN-DP-289-2016";
        assert_eq!(
            detect_statement_type(note_text),
            StatementType::ContractNote
        );
        assert_eq!(
            StatementType::ContractNote.default_template_id(),
            Some(CONTRACT_NOTE_TEMPLATE_ID)
        );
    }

    /// A made-up NPS monthly statement in the CRA's older side-by-side
    /// layout, drawn the way the CRA draws it: standard fonts (no widths),
    /// one text block per cell, `()` for a blank cell, locked with RC4 and a
    /// password.
    #[test]
    fn reads_a_locked_side_by_side_nps_statement() {
        use crate::activities::parsers::nps_statement::tests::SIDE_BY_SIDE_PDF_TEXT;
        use crate::activities::parsers::nps_statement::BLANK_CELL;
        use lopdf::{dictionary, EncryptionState, EncryptionVersion, Object, Permissions, Stream};

        let mut content = String::new();
        for (i, line) in SIDE_BY_SIDE_PDF_TEXT.lines().enumerate() {
            let text = if line == BLANK_CELL { "" } else { line };
            let text = text.replace('(', "\\(").replace(')', "\\)");
            let y = 800 - (i % 130) * 6;
            content.push_str(&format!("BT /F1 6 Tf 40 {y} Td ({text}) Tj ET\n"));
        }
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(font_id) },
            },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
        });
        doc.trailer.set("Root", Object::Reference(catalog_id));
        let id = vec![0x24u8; 16];
        doc.trailer.set(
            "ID",
            Object::Array(vec![
                Object::String(id.clone(), lopdf::StringFormat::Literal),
                Object::String(id, lopdf::StringFormat::Literal),
            ]),
        );
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &doc,
            owner_password: "owner-sample",
            user_password: "SAMP0101",
            key_length: 40,
            permissions: Permissions::all(),
        })
        .unwrap();
        doc.encrypt(&state).unwrap();
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();

        let result = parse_pdf(&bytes, Some("samp0101")).unwrap();
        assert_eq!(result.statement_type, StatementType::NpsStatement);
        let rows = &result.parsed.rows;
        let holdings: Vec<_> = rows
            .iter()
            .filter(|r| r[1] == "HOLDING BALANCE")
            .map(|r| (r[4].as_str(), r[5].as_str()))
            .collect();
        assert_eq!(holdings, vec![("30", "26"), ("100", "23"), ("20", "12.5")]);
        assert_eq!(rows.iter().filter(|r| r[1] == "SELL").count(), 6);
    }

    // A made-up CAMS statement drawn the way macOS Preview re-saves one: the
    // scheme heading in pieces that touch, each its own text block.
    mod pieces {
        use super::*;
        use lopdf::{dictionary, Object, Stream};

        /// Every glyph is 500/1000 wide at size 8: 4 points.
        const SIZE: f64 = 8.0;
        const GLYPH: f64 = 4.0;

        fn block(x: f64, y: f64, text: &str) -> String {
            let escaped = text.replace('(', "\\(").replace(')', "\\)");
            format!("BT {SIZE} 0 0 {SIZE} {x} {y} Tm /F1 1 Tf ({escaped}) Tj ET\n")
        }

        /// Draw `parts` one after another on a line, each touching the last.
        fn touching(x: f64, y: f64, parts: &[&str]) -> String {
            let mut out = String::new();
            let mut at = x;
            for part in parts {
                out.push_str(&block(at, y, part));
                at += part.len() as f64 * GLYPH;
            }
            out
        }

        fn document(transactions: bool) -> Document {
            let mut content = String::new();
            content.push_str(&block(40.0, 800.0, "Consolidated Account Statement"));
            content.push_str(&block(40.0, 788.0, "CAMS + KFintech"));
            content.push_str(&block(40.0, 776.0, "Example Mutual Fund"));
            content.push_str(&block(
                40.0,
                764.0,
                "Folio No: 1234567 PAN: XXXXX0000X KYC: OK PAN: OK",
            ));
            content.push_str(&touching(
                40.0,
                752.0,
                &[
                    "X01GZ",
                    "-",
                    "Example Tax Saver Fund ",
                    "(",
                    "Non",
                    "-",
                    "Demat",
                    ") - ",
                    "ISIN",
                    ": ",
                    "INF",
                    "000",
                    "X",
                    "01",
                    "CC",
                    "3",
                    "(",
                    "Advisor: DIRECT)",
                ],
            ));
            // A real gap between two columns still reads as a space.
            content.push_str(&block(400.0, 752.0, "Registrar : CAMS"));
            content.push_str(&block(40.0, 740.0, "Opening Unit Balance: 0.000"));
            if transactions {
                content.push_str(&touching(
                    40.0,
                    728.0,
                    &[
                        "11-Jul-2017",
                        " Purchase",
                        " 3,500.00",
                        " 121.275",
                        " 28.86",
                        " 121.275",
                    ],
                ));
            }
            content.push_str(&block(40.0, 716.0, "Closing Unit Balance: 121.275"));

            let mut doc = Document::with_version("1.4");
            let pages_id = doc.new_object_id();
            let font_id = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Helvetica",
                "Encoding" => "WinAnsiEncoding",
                "FirstChar" => 32,
                "LastChar" => 126,
                "Widths" => (32..=126).map(|_| Object::Integer(500)).collect::<Vec<_>>(),
            });
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Contents" => Object::Reference(content_id),
                "Resources" => dictionary! {
                    "Font" => dictionary! { "F1" => Object::Reference(font_id) },
                },
            });
            doc.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog_id = doc.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => Object::Reference(pages_id),
            });
            doc.trailer.set("Root", Object::Reference(catalog_id));
            let id = vec![0x42u8; 16];
            doc.trailer.set(
                "ID",
                Object::Array(vec![
                    Object::String(id.clone(), lopdf::StringFormat::Literal),
                    Object::String(id, lopdf::StringFormat::Literal),
                ]),
            );
            doc
        }

        fn bytes(mut doc: Document) -> Vec<u8> {
            let mut out = Vec::new();
            doc.save_to(&mut out).unwrap();
            out
        }

        #[test]
        fn joins_pieces_that_touch() {
            let text = extract_positioned_text(&document(true));
            assert!(
                text.contains(
                    "X01GZ-Example Tax Saver Fund (Non-Demat) - ISIN: INF000X01CC3(Advisor: DIRECT) Registrar : CAMS"
                ),
                "{text}"
            );
            assert!(
                text.contains("11-Jul-2017 Purchase 3,500.00 121.275 28.86 121.275"),
                "{text}"
            );
        }

        #[test]
        fn keeps_spaces_between_words() {
            let mut doc = document(true);
            let page_id = *doc.get_pages().get(&1).unwrap();
            let mut content = String::new();
            // Words most of a space apart (4 points here), and words split by a
            // piece that is only a space.
            content.push_str(&block(40.0, 600.0, "Opening"));
            content.push_str(&block(40.0 + 7.0 * GLYPH + 3.0, 600.0, "Balance"));
            content.push_str(&touching(40.0, 580.0, &["Unit", " ", "Price"]));
            // Spacing set inside q ... Q does not leak out of it.
            content.push_str(&format!(
                "q BT 2 Tc {SIZE} 0 0 {SIZE} 40 560 Tm /F1 1 Tf (AB) Tj ET Q\n"
            ));
            content.push_str(&format!(
                "BT {SIZE} 0 0 {SIZE} 40 540 Tm /F1 1 Tf (CD) Tj (EF) Tj ET\n"
            ));
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            doc.get_dictionary_mut(page_id)
                .unwrap()
                .set("Contents", Object::Reference(content_id));
            let text = extract_positioned_text(&doc);
            assert!(text.contains("Opening Balance"), "{text}");
            assert!(text.contains("Unit Price"), "{text}");
            assert!(text.contains("CDEF"), "{text}");
        }

        #[test]
        fn survives_a_broken_width_table() {
            let mut doc = Document::with_version("1.4");
            let descendant = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "CIDFontType2",
                "W" => vec![
                    Object::Integer(-5), Object::Integer(10), Object::Integer(500),
                    Object::Integer(10), Object::Integer(4_000_000_000), Object::Integer(500),
                ],
            });
            let font = dictionary! {
                "Type" => "Font",
                "Subtype" => "Type0",
                "Encoding" => "Identity-H",
                "DescendantFonts" => vec![Object::Reference(descendant)],
            };
            // A negative first CID stops the read; nothing panics or grows.
            assert!(FontWidths::of(&doc, &font).is_some());

            let mut font = font;
            font.set("Encoding", "UniJIS-UCS2-H");
            assert!(FontWidths::of(&doc, &font).is_none());

            let huge = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "CIDFontType2",
                "W" => vec![Object::Integer(10), Object::Integer(4_000_000_000), Object::Integer(500)],
            });
            font.set("Encoding", "Identity-H");
            font.set("DescendantFonts", vec![Object::Reference(huge)]);
            let widths = FontWidths::of(&doc, &font).unwrap();
            assert!(widths.cid_widths.len() <= 0x10000);
        }

        #[test]
        fn reads_a_statement_drawn_in_pieces() {
            let result = parse_pdf(&bytes(document(true)), None).unwrap();
            assert_eq!(result.statement_type, StatementType::CamsCas);
            let rows = &result.parsed.rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0][2], "Example Tax Saver Fund");
            assert_eq!(rows[0][3], "INF000X01CC3");
        }

        #[test]
        fn reads_a_password_protected_statement() {
            let mut doc = document(true);
            let version = lopdf::EncryptionVersion::V2 {
                document: &doc,
                owner_password: "owner",
                user_password: "secret",
                key_length: 128,
                permissions: lopdf::Permissions::PRINTABLE,
            };
            let state = lopdf::EncryptionState::try_from(version).unwrap();
            doc.encrypt(&state).unwrap();
            let locked = bytes(doc);

            let err = parse_pdf(&locked, None).unwrap_err().to_string();
            assert!(err.contains("password-protected"), "{err}");
            let result = parse_pdf(&locked, Some("secret")).unwrap();
            assert_eq!(result.parsed.rows.len(), 1);
            assert_eq!(result.parsed.rows[0][3], "INF000X01CC3");
        }

        #[test]
        fn says_so_when_no_transactions_are_read() {
            let err = parse_pdf(&bytes(document(false)), None)
                .unwrap_err()
                .to_string();
            assert!(err.contains("no transactions could be read"), "{err}");
            // Not mistaken for a password problem by the import page.
            let lower = err.to_lowercase();
            assert!(
                !lower.contains("password")
                    && !lower.contains("encrypt")
                    && !lower.contains("decrypt")
            );
        }
    }
}
