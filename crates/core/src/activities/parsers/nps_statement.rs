//! NPS transaction statements from the Central Recordkeeping Agency (CRA).
//!
//! The CRA gives a subscriber the same statement in two forms: a yearly CSV
//! download ("NPS Transaction Statement for Tier I Account", one financial
//! year) and a monthly PDF sent by email. Both list, in order:
//!
//! - an investment summary and a scheme-wise summary (units and NAV of each
//!   scheme on the last day),
//! - contribution and redemption details (money in, by month),
//! - transaction details: for each scheme, an opening balance, the units
//!   credited or debited with amount and NAV, and a closing balance.
//!
//! The reader turns the document into a flat list of cells (CSV fields, or
//! PDF text lines) and reads the transaction details from them. Output rows
//! use the CDSL e-CAS layout ([`CDSL_HEADERS`]) and its NPS account key
//! ([`NPS_ACCOUNT`]), so the `system_cdsl_cas` template, the closing-balance
//! check and the NPS defaults of the import apply unchanged, and a scheme is
//! named the same way whichever statement brought it in.

use rust_decimal::Decimal;

use super::cdsl_cas::{
    fmt, nps_scheme_name, number, CDSL_HEADERS, HOLDING_BALANCE, LABEL_BUY, LABEL_SELL, NPS_ACCOUNT,
};

/// `Particulars` of the row that stands for a statement's opening units.
/// The import review keeps these rows out unless the account lacks the units
/// (the earlier statements weren't imported); their cost is an estimate, the
/// opening units at the first NAV of the statement.
pub const NPS_OPENING_PARTICULARS: &str = "Opening balance (estimated cost)";

/// A line of PDF text that stands for a blank table cell. Only the older
/// monthly layout (schemes side by side, see [`is_side_by_side_layout`]) is
/// read with these; elsewhere they are dropped.
pub const BLANK_CELL: &str = "[blank cell]";

/// Whether the text is an NPS transaction statement.
pub fn is_nps_statement(text: &str) -> bool {
    let head: String = text.chars().take(4000).collect::<String>().to_uppercase();
    head.contains("NPS TRANSACTION STATEMENT") && head.contains("PRAN")
}

/// Whether the bytes are a CSV (or text) NPS transaction statement.
pub fn looks_like_nps_csv(content: &[u8]) -> bool {
    if content.starts_with(b"%PDF") {
        return false;
    }
    let head = &content[..content.len().min(4000)];
    let text = String::from_utf8_lossy(head);
    is_nps_statement(text.trim_start_matches('\u{feff}'))
}

/// Fields of one CSV line. Quotes may wrap a field; a leading `'` (the CRA
/// writes the PRAN as `'1234...`) is dropped.
fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    fields.push(current);
    fields
        .into_iter()
        .map(|f| f.trim().trim_start_matches('\'').trim().to_string())
        .collect()
}

/// The document as a list of non-empty cells.
fn cells(text: &str, csv: bool) -> Vec<String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut out = Vec::new();
    for line in text.lines() {
        if csv {
            out.extend(csv_fields(line).into_iter().filter(|f| !f.is_empty()));
        } else {
            let t = line.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    out
}

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

/// A statement date (`11-May-2010`, `02-Nov-26`) as `dd-Mon-yyyy`, the form
/// the import reads for every Indian statement.
fn statement_date(text: &str) -> Option<String> {
    let parts: Vec<&str> = text.trim().split(['-', '/']).collect();
    let [day, month, year] = parts.as_slice() else {
        return None;
    };
    let day: u32 = day.parse().ok().filter(|d| (1..=31).contains(d))?;
    let month_index = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(month))?;
    let year: u32 = match year.len() {
        2 => 2000 + year.parse::<u32>().ok()?,
        4 => year.parse().ok()?,
        _ => return None,
    };
    let month = MONTHS[month_index];
    let month = format!("{}{}", &month[..1], month[1..].to_lowercase());
    Some(format!("{day:02}-{month}-{year}"))
}

fn is_date(text: &str) -> bool {
    statement_date(text).is_some()
}

/// Column headings of the transaction tables.
fn is_table_heading(text: &str) -> bool {
    let t = text.trim().to_uppercase();
    matches!(
        t.as_str(),
        "DATE" | "DESCRIPTION" | "AMOUNT" | "NAV" | "UNITS" | "PARTICULARS"
    ) || t.starts_with("AMOUNT (")
}

/// Headings of the scheme-wise summary.
fn is_summary_heading(text: &str) -> bool {
    let t = text.trim().to_uppercase();
    t.starts_with("PARTICULARS")
        || t.starts_with("SCHEME WISE VALUE")
        || t.starts_with("HOLDINGS(")
        || t.contains("( U )")
        || t.contains("( N )")
        || t.contains("(IN RS)")
}

/// Units and NAV of each scheme from the scheme-wise summary.
fn scheme_summary(cells: &[String]) -> Vec<(String, Decimal, Decimal)> {
    let Some(start) = cells
        .iter()
        .position(|c| c.to_uppercase().contains("SCHEME WISE SUMMARY"))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut name: Vec<&str> = Vec::new();
    let mut numbers: Vec<Decimal> = Vec::new();
    for cell in &cells[start + 1..] {
        let upper = cell.to_uppercase();
        if upper.starts_with("CHANGES MADE")
            || upper.starts_with("CONTRIBUTION/REDEMPTION")
            || upper.starts_with("TRANSACTION DETAILS")
        {
            break;
        }
        if is_summary_heading(cell) {
            continue;
        }
        if let Some(n) = number(cell) {
            numbers.push(n);
            if numbers.len() == 3 && !name.is_empty() {
                // Value, units, NAV.
                out.push((nps_scheme_name(&name.join(" ")), numbers[1], numbers[2]));
                name.clear();
                numbers.clear();
            }
        } else {
            if !numbers.is_empty() {
                numbers.clear();
                name.clear();
            }
            name.push(cell);
        }
    }
    out
}

/// One row of a scheme's transaction table.
struct TableRow {
    date: String,
    description: String,
    numbers: Vec<Decimal>,
}

/// A year on its own ("2025", "2025."), as a description split at a comma
/// ("By Contribution for September,2025") or wrapped onto the next line
/// leaves it.
fn is_year(text: &str) -> bool {
    let t = text.trim().trim_end_matches('.');
    t.len() == 4
        && t.chars().all(|c| c.is_ascii_digit())
        && t.parse::<u32>().is_ok_and(|y| (1990..=2100).contains(&y))
}

/// Whether a description ends with a month name ("... for September").
fn ends_with_month(description: &[String]) -> bool {
    description
        .last()
        .and_then(|d| d.trim_end_matches([',', ' ']).rsplit([' ', ',']).next())
        .is_some_and(|word| {
            word.len() >= 3
                && MONTHS.iter().any(|m| word.to_uppercase().starts_with(m))
                && word.chars().all(|c| c.is_ascii_alphabetic())
        })
}

/// Lines of the statement's own header, which a PDF repeats at the top of
/// each page and which name no scheme ("NPS Transaction Statement for Tier I
/// Account", the PRAN, the period).
fn is_page_header(upper: &str) -> bool {
    upper.contains("STATEMENT") || upper.contains("ACCOUNT") || upper.starts_with("PRAN")
}

/// Whether text gathered before a table's headings names a scheme: a
/// pension fund, or one of the fund managers.
fn names_a_scheme(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.contains("PENSION") || nps_scheme_name(name).contains("PENSION FUND SCHEME")
}

/// Each scheme's transaction table, in statement order.
fn transaction_tables(cells: &[String]) -> Vec<(String, Vec<TableRow>)> {
    let Some(start) = cells
        .iter()
        .position(|c| c.trim().eq_ignore_ascii_case("TRANSACTION DETAILS"))
    else {
        return Vec::new();
    };
    let mut tables: Vec<(String, Vec<TableRow>)> = Vec::new();
    let mut pending_name: Vec<&str> = Vec::new();
    let mut i = start + 1;
    while i < cells.len() {
        let cell = cells[i].as_str();
        let upper = cell.to_uppercase();
        if upper.starts_with("NOTE:") || upper.starts_with("NOTES") {
            break;
        }
        if is_table_heading(cell) {
            // Headings repeated on a new page, with no scheme name before
            // them, continue the current table.
            if upper == "DATE" && !pending_name.is_empty() {
                let name = pending_name.join(" ");
                if names_a_scheme(&name) {
                    tables.push((nps_scheme_name(&name), Vec::new()));
                }
                pending_name.clear();
            }
            i += 1;
            continue;
        }
        if let (Some(date), Some((_, rows))) = (statement_date(cell), tables.last_mut()) {
            // Description lines, then up to three numbers: amount, NAV and
            // units, or fewer when a cell is blank (the units alone for an
            // opening or closing balance).
            let mut description: Vec<String> = Vec::new();
            let mut numbers = Vec::new();
            let mut j = i + 1;
            while j < cells.len() {
                let next = cells[j].as_str();
                if is_date(next) || is_table_heading(next) {
                    break;
                }
                if numbers.is_empty() && is_year(next) && ends_with_month(&description) {
                    // The year of "for September,2025", split off.
                    if let Some(last) = description.last_mut() {
                        *last = format!("{},{}", last.trim_end_matches(','), next.trim());
                    }
                } else if let Some(n) = number(next) {
                    if description.is_empty() || numbers.len() == 3 {
                        break;
                    }
                    numbers.push(n);
                } else if numbers.is_empty() && description.len() < 4 {
                    description.push(next.to_string());
                } else {
                    break;
                }
                j += 1;
            }
            rows.push(TableRow {
                date,
                description: description.join(" "),
                numbers,
            });
            i = j;
            continue;
        }
        if number(cell).is_none() {
            // A scheme's name, possibly over two lines. Anything else here
            // (a page header between tables) is not part of a name.
            let name_part = !is_page_header(&upper)
                && (["PENSION", "SCHEME", "TIER", "POP", "GOVT"]
                    .iter()
                    .any(|w| upper.contains(w))
                    || upper.starts_with('-'));
            if name_part {
                pending_name.push(cell);
            } else {
                pending_name.clear();
            }
        }
        i += 1;
    }
    tables
}

/// Whether the monthly PDF uses the CRA's older layout (statements up to
/// about August 2026): one transaction table with the schemes side by side,
/// each with its own amount, NAV and units columns, and a scheme-wise summary
/// with one column per scheme. The table starts with its `Date` and
/// `Particulars` headings, where the newer layout starts with a scheme name.
pub fn is_side_by_side_layout(text: &str) -> bool {
    side_by_side(&cells(text, false))
}

/// Rows of a side-by-side statement that could not be split into the
/// schemes' columns, as `date description`. Empty for the newer layout.
pub fn side_by_side_unread_rows(text: &str) -> Vec<String> {
    let cells = cells(text, false);
    if !side_by_side(&cells) {
        return Vec::new();
    }
    side_by_side_tables(&cells).unread
}

fn side_by_side(cells: &[String]) -> bool {
    let Some(start) = cells
        .iter()
        .position(|c| c.trim().eq_ignore_ascii_case("TRANSACTION DETAILS"))
    else {
        return false;
    };
    let mut next = cells[start + 1..].iter().filter(|c| *c != BLANK_CELL);
    matches!(
        (next.next(), next.next()),
        (Some(a), Some(b)) if a.eq_ignore_ascii_case("DATE") && b.eq_ignore_ascii_case("PARTICULARS")
    )
}

/// Headings over each scheme's columns in the side-by-side layout.
fn is_column_heading(upper: &str) -> bool {
    upper.starts_with("AMOUNT") || upper.starts_with("NAV") || upper == "UNITS" || upper == "(RS)"
}

/// Each scheme's transaction rows from the side-by-side layout, in the order
/// the schemes first appear. A scheme switch starts a second table, with the
/// headings again and the new schemes; a scheme in both keeps one list.
///
/// A row is the date, the description, then each scheme's cells, blank ones
/// as [`BLANK_CELL`]. A statement with an intermediary-charges column has one
/// more cell before the schemes'.
fn side_by_side_tables(cells: &[String]) -> SideBySide {
    let mut tables: Vec<(String, Vec<TableRow>)> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let Some(start) = cells
        .iter()
        .position(|c| c.trim().eq_ignore_ascii_case("TRANSACTION DETAILS"))
    else {
        return SideBySide { tables, unread };
    };
    let mut schemes: Vec<String> = Vec::new();
    let mut extra_columns = 0;
    let mut i = start + 1;
    while i < cells.len() {
        let cell = cells[i].as_str();
        let upper = cell.trim().to_uppercase();
        if upper.starts_with("NOTE:") || upper.starts_with("NOTES") {
            break;
        }
        if upper == "DATE" {
            // Headings: the schemes' names, each followed by its columns'
            // headings, up to the first row's date.
            schemes.clear();
            extra_columns = 0;
            let mut name: Vec<&str> = Vec::new();
            i += 1;
            while i < cells.len() && !is_date(&cells[i]) {
                let heading = cells[i].trim();
                let upper = heading.to_uppercase();
                if heading == BLANK_CELL || upper == "PARTICULARS" {
                } else if upper.contains("INTERMEDIARY CHARGES") {
                    extra_columns = 1;
                    name.clear();
                } else if is_column_heading(&upper) {
                    if !name.is_empty() {
                        schemes.push(nps_scheme_name(&name.join(" ")));
                        name.clear();
                    }
                } else {
                    name.push(heading);
                }
                i += 1;
            }
            continue;
        }
        let Some(date) = statement_date(cell) else {
            i += 1;
            continue;
        };
        // The description, then one cell per column.
        let mut description: Vec<String> = Vec::new();
        let mut values: Vec<Option<Decimal>> = Vec::new();
        let mut j = i + 1;
        while j < cells.len() {
            let next = cells[j].trim();
            if is_date(next) || next.eq_ignore_ascii_case("DATE") {
                break;
            }
            if values.is_empty() && is_year(next) && ends_with_month(&description) {
                // The year of "for April,2026", wrapped onto its own line.
                if let Some(last) = description.last_mut() {
                    *last = format!("{},{}", last.trim_end_matches(','), next);
                }
            } else if next == BLANK_CELL || is_dash(next) {
                values.push(None);
            } else if let Some(n) = number(next) {
                values.push(Some(n));
            } else if values.is_empty() {
                description.push(next.to_string());
            } else {
                break;
            }
            j += 1;
        }
        i = j;
        let description = description.join(" ");
        // The charges column, when the table has one, comes first.
        let split = values
            .get(extra_columns..)
            .and_then(|cells| split_schemes(cells, schemes.len()));
        let Some(per_scheme) = split else {
            if !values.is_empty() {
                unread.push(format!("{date} {description}").trim().to_string());
            }
            continue;
        };
        for (scheme, (amount, nav, units)) in schemes.iter().zip(per_scheme) {
            let Some(units) = units else {
                continue;
            };
            let numbers = [amount, nav, Some(units)].into_iter().flatten().collect();
            let row = TableRow {
                date: date.clone(),
                description: description.clone(),
                numbers,
            };
            match tables.iter_mut().find(|(name, _)| name == scheme) {
                Some((_, rows)) => rows.push(row),
                None => tables.push((scheme.clone(), vec![row])),
            }
        }
    }
    SideBySide { tables, unread }
}

/// The side-by-side transaction tables, and the rows that could not be split
/// into the schemes' columns (`date description`), which the caller reports
/// rather than import a statement whose units won't add up.
struct SideBySide {
    tables: Vec<(String, Vec<TableRow>)>,
    unread: Vec<String>,
}

/// One scheme's amount, NAV and units in a row.
type SchemeCells = (Option<Decimal>, Option<Decimal>, Option<Decimal>);

/// A dash the CRA may print for an empty cell.
fn is_dash(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c == '-')
}

/// Split one row's cells into each scheme's amount, NAV and units. Each
/// scheme's cells end with its units: three (amount, NAV, units) when it has
/// a transaction, and for a balance row two or three (its blank amount and
/// NAV cell drawn once or twice). Reading left to right, a scheme takes three
/// cells when the rest must be all threes, two when the rest must be all
/// twos, and otherwise by its cells: a blank then a number is a balance's
/// two. Two cells must start with the blank. `None` when the cells don't
/// split exactly.
fn split_schemes(values: &[Option<Decimal>], count: usize) -> Option<Vec<SchemeCells>> {
    if count == 0 || values.len() < 2 * count || values.len() > 3 * count {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut at = 0;
    for left in (1..=count).rev() {
        let rest = values.len() - at;
        let balance = values.get(at).is_some_and(Option::is_none)
            && values.get(at + 1).is_some_and(Option::is_some);
        let width = if rest == 3 * left || (rest != 2 * left && !balance) {
            3
        } else {
            2
        };
        let cells = values.get(at..at + width)?;
        out.push(match *cells {
            [amount, nav, units] => (amount, nav, units),
            // Two cells only for a balance: the blank, then the units.
            [None, units] => (None, None, units),
            _ => return None,
        });
        at += width;
    }
    (at == values.len()).then_some(out)
}

/// Units and NAV of each scheme from the side-by-side scheme-wise summary:
/// the schemes' values, then their units, then their NAVs, each in scheme
/// order. The names are left out (they wrap onto lines shared with the next
/// scheme's); a scheme is matched by its closing units instead.
fn side_by_side_summary(cells: &[String]) -> Vec<(Decimal, Decimal)> {
    let Some(start) = cells
        .iter()
        .position(|c| c.to_uppercase().contains("SCHEME WISE SUMMARY"))
    else {
        return Vec::new();
    };
    let mut numbers = Vec::new();
    for cell in &cells[start + 1..] {
        let upper = cell.to_uppercase();
        if upper.starts_with("CHANGES MADE")
            || upper.starts_with("CONTRIBUTION/REDEMPTION")
            || upper.starts_with("TRANSACTION DETAILS")
        {
            break;
        }
        if let Some(n) = number(cell) {
            numbers.push(n);
        }
    }
    if numbers.is_empty() || numbers.len() % 3 != 0 {
        return Vec::new();
    }
    let count = numbers.len() / 3;
    let (values, rest) = numbers.split_at(count);
    let (units, navs) = rest.split_at(count);
    // Each value is units × NAV; anything else means the numbers were not
    // the three rows of the summary, and they are left out.
    let adds_up = values
        .iter()
        .zip(units)
        .zip(navs)
        .all(|((value, units), nav)| {
            let product = (units * nav).round_dp(2);
            (product - value).abs() <= Decimal::ONE.max(value.abs() / Decimal::from(1000))
        });
    if !adds_up {
        return Vec::new();
    }
    units.iter().copied().zip(navs.iter().copied()).collect()
}

/// A scheme's name reduced to its letters and digits, to match the
/// scheme-wise summary with a transaction table.
fn scheme_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_uppercase()
}

/// Amount, NAV and units of a transaction row. A row with a blank cell has
/// fewer numbers; the units are always the last. With two, the other is the
/// NAV when it is close to the scheme's NAV around then (`nav_near`), and
/// otherwise the amount. With the units alone, the NAV is `nav_near`.
fn row_values(
    numbers: &[Decimal],
    nav_near: Option<Decimal>,
) -> Option<(Decimal, Decimal, Decimal)> {
    match *numbers {
        [amount, nav, units] => Some((amount, nav, units)),
        [other, units] if !units.is_zero() => {
            let looks_like_nav = nav_near.is_some_and(|near| {
                !near.is_zero() && ((other.abs() / near) - Decimal::ONE).abs() < Decimal::new(5, 1)
            });
            if looks_like_nav {
                Some((
                    (other.abs() * units).round_dp(2) * sign(units),
                    other.abs(),
                    units,
                ))
            } else {
                Some((other, (other / units).abs().round_dp(4), units))
            }
        }
        [units] if !units.is_zero() => {
            let nav = nav_near?;
            Some(((nav * units).round_dp(2), nav, units))
        }
        _ => None,
    }
}

fn sign(d: Decimal) -> Decimal {
    if d < Decimal::ZERO {
        -Decimal::ONE
    } else {
        Decimal::ONE
    }
}

fn row(
    date: &str,
    label: &str,
    scheme: &str,
    units: Decimal,
    nav: Decimal,
    amount: Decimal,
    particulars: &str,
) -> Vec<String> {
    vec![
        date.to_string(),
        label.to_string(),
        scheme.to_string(),
        String::new(),
        fmt(units),
        fmt(nav),
        fmt(amount),
        NPS_ACCOUNT.to_string(),
        String::new(),
        String::new(),
        particulars.to_string(),
    ]
}

/// Read an NPS transaction statement (see the module docs). `csv` says
/// whether the text is the yearly CSV (fields split by commas) or text read
/// from the monthly PDF (one cell a line).
///
/// Rows, in the [`CDSL_HEADERS`] layout:
/// - a credit of units is a `BUY` and a debit (charges, a correction, a
///   withdrawal or switch) a `SELL`, with amount, NAV and units;
/// - each scheme's opening units, when there are any, as a `BUY` dated on
///   the opening day with [`NPS_OPENING_PARTICULARS`], priced at the
///   scheme's first NAV in the statement;
/// - each scheme's closing units as a `HOLDING BALANCE` row, at the NAV of
///   the scheme-wise summary.
pub fn parse_nps_statement(text: &str, csv: bool) -> (Vec<String>, Vec<Vec<String>>) {
    let headers = CDSL_HEADERS.iter().map(|h| h.to_string()).collect();
    let mut cells = cells(text, csv);
    // The yearly CSV drops its empty fields, so its columns can't be told
    // apart: only the PDF is read side by side.
    let wide = !csv && side_by_side(&cells);
    if !wide {
        cells.retain(|c| c != BLANK_CELL);
    }
    let (summary, units_summary, tables) = if wide {
        (
            Vec::new(),
            side_by_side_summary(&cells),
            side_by_side_tables(&cells).tables,
        )
    } else {
        (
            scheme_summary(&cells),
            Vec::new(),
            transaction_tables(&cells),
        )
    };
    let mut transactions = Vec::new();
    let mut openings = Vec::new();
    let mut holdings = Vec::new();

    for (scheme, rows) in tables {
        let full_rows = || {
            rows.iter()
                .filter(|r| r.numbers.len() == 3 && !r.numbers[1].is_zero())
        };
        let first_nav = full_rows().next().map(|r| r.numbers[1].abs());
        let last_nav = full_rows().next_back().map(|r| r.numbers[1].abs());
        // The summary and the table can spell a scheme differently where the
        // name doesn't normalise (run-together words), so compare letters.
        let key = scheme_key(&scheme);
        let summary_nav = summary
            .iter()
            .find(|(name, _, _)| scheme_key(name) == key)
            .map(|(_, _, nav)| *nav)
            .or_else(|| {
                // The side-by-side summary has no names: the scheme whose
                // units are this table's closing units.
                let closing = rows
                    .iter()
                    .rfind(|r| r.description.to_lowercase().contains("closing balance"))
                    .and_then(|r| r.numbers.last())?;
                let mut same = units_summary.iter().filter(|(units, _)| units == closing);
                match (same.next(), same.next()) {
                    // Two schemes with these units: no telling which NAV.
                    (Some((_, nav)), None) => Some(*nav),
                    _ => None,
                }
            })
            .filter(|nav| !nav.is_zero());
        let mut nav_so_far = first_nav.or(summary_nav);
        for r in &rows {
            let lower = r.description.to_lowercase();
            if lower.contains("opening balance") {
                let units = r.numbers.last().copied().unwrap_or_default();
                if units > Decimal::ZERO {
                    if let Some(nav) = first_nav.or(summary_nav) {
                        openings.push(row(
                            &r.date,
                            LABEL_BUY,
                            &scheme,
                            units,
                            nav,
                            (units * nav).round_dp(2),
                            NPS_OPENING_PARTICULARS,
                        ));
                    }
                }
            } else if lower.contains("closing balance") {
                let units = r.numbers.last().copied().unwrap_or_default();
                // No NAV at all would give the holding a price of 0.
                let Some(nav) = summary_nav.or(last_nav) else {
                    continue;
                };
                holdings.push(row(
                    &r.date,
                    HOLDING_BALANCE,
                    &scheme,
                    units,
                    nav,
                    (units * nav).round_dp(2),
                    "",
                ));
            } else if let Some((amount, nav, units)) = row_values(&r.numbers, nav_so_far) {
                if units.is_zero() {
                    continue;
                }
                if r.numbers.len() == 3 {
                    nav_so_far = Some(nav.abs());
                }
                let label = if units < Decimal::ZERO || amount < Decimal::ZERO {
                    LABEL_SELL
                } else {
                    LABEL_BUY
                };
                transactions.push(row(
                    &r.date,
                    label,
                    &scheme,
                    units.abs(),
                    nav.abs(),
                    amount.abs(),
                    r.description.trim_end_matches('.'),
                ));
            }
        }
    }

    let mut out = openings;
    out.extend(transactions);
    out.extend(holdings);
    (headers, out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Made-up statements in the CRA layouts; no real subscriber's data.
    const YEARLY_CSV: &str = "NPS Transaction Statement for Tier I Account\n\
\n\
Subscriber Details\n\
\n\
PRAN,'999900001111\n\
Subscriber Name,SAMPLE SUBSCRIBER\n\
\n\
Investment Details - Scheme Wise Summary\n\
Particulars,Scheme wise Value of your Holdings(Investments) (in Rs) (E = U * N),Total Units ( U ),NAV as on 31-Mar-2015 ( N ),\n\
SBI PENSION FUND SCHEME - CENTRAL GOVT,2200.00,200.0000,11.0000,\n\
NPS TRUST- A/C - UTI PENSION FUND SCHEME - CENTRAL GOVT,1050.00,100.0000,10.5000,\n\
\n\
 Contribution/Redemption Details during the selected period\n\
\n\
Date,Particulars,Uploaded By,Employee Contribution(Rs),Employer's Contribution(Rs),Total(Rs),\n\
10-May-2014,For April 2014,Sample Office,500.00,500.00,1000.00,\n\
\n\
Transaction Details\n\
\n\
\n\
SBI PENSION FUND SCHEME - CENTRAL GOVT\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2014,Opening balance,,,150.0000\n\
10-May-2014,By Contribution for April2014.,520.00,10.4000,50.0000\n\
20-Mar-2015,Units adjusted due to review of transactions as directed by PFRDA,(104.00),10.4000,(10.0000)\n\
25-Mar-2015,By Contribution for April2014.,108.00,10.8000,10.0000\n\
31-Mar-2015,Closing Balance,,,200.0000\n\
\n\
\n\
NPS TRUST- A/C - UTI PENSION FUND SCHEME - CENTRAL GOVT\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2014,Opening balance,,,0.0000\n\
10-May-2014,By Contribution for April2014.,1000.00,10.0000,100.0000\n\
31-Mar-2015,Closing Balance,,,100.0000\n";

    // Text as the PDF reader gives it: one cell a line, names wrapped.
    const MONTHLY_PDF_TEXT: &str = "NPS TRANSACTION STATEMENT\n\
Oct 01, 2025 To Oct 31, 2025\n\
NPS Transaction Statement for Tier I Account\n\
PRAN\n\
999900002222\n\
Investment Details - Scheme Wise Summary\n\
Particulars\n\
Scheme wise Value of your\n\
Holdings(Investments) (in Rs) ( E = U * N)\n\
Total Units ( U )\n\
NAV ( N )\n\
ICICI PENSION FUND SCHEME E - TIER I POP\n\
12,345.60\n\
1,234.5600\n\
10.0000\n\
NPS TRUST- A/C HDFC PENSION FUND MANAGEMENT LIMITED SCHEME\n\
C - TIER I POP\n\
2,000.00\n\
100.0000\n\
20.0000\n\
Changes made during the selected period\n\
No change affected in this period.\n\
Transaction Details\n\
NPS TRUST- A/C HDFC PENSION FUND MANAGEMENT LIMITED SCHEME C\n\
- TIER I POP\n\
Date\n\
 Description \n\
Amount\n\
NAV\n\
Units\n\
01-Oct-25\n\
Opening Balance\n\
90.0000\n\
03-Oct-25\n\
By Contribution for September,2025\n\
200.00\n\
20.0000\n\
10.0000\n\
31-Oct-25\n\
Closing Balance\n\
100.0000\n\
ICICI PENSION FUND SCHEME E - TIER I POP\n\
Date\n\
 Description \n\
Amount\n\
NAV\n\
Units\n\
01-Oct-25\n\
Opening Balance\n\
1,134.5600\n\
03-Oct-25\n\
By Contribution for September,2025\n\
1,000.00\n\
10.0000\n\
100.0000\n\
15-Oct-25\n\
Billing for Q2 2025-2026\n\
(1.00)\n\
10.0000\n\
(0.1000)\n\
31-Oct-25\n\
Closing Balance\n\
1,234.4600\n\
Note:\n\
1\n\
The 'Investment Details' section gives an overall status\n";

    /// Text of a made-up monthly PDF in the older side-by-side layout, as
    /// the PDF reader gives it with blank cells kept: a charges column, a
    /// scheme switch (Kotak E and G into ICICI E and LIC G) that starts a
    /// second table, and balance rows whose blank amount and NAV cell is
    /// drawn once or twice.
    pub(crate) const SIDE_BY_SIDE_PDF_TEXT: &str = "NPS TRANSACTION STATEMENT\n\
May 01, 2026 To May 31, 2026\n\
NPS Transaction Statement for Tier I Account\n\
PRAN\n\
999900003333\n\
Investment Details - Scheme Wise Summary\n\
Particulars\n\
References\n\
Scheme wise Value of your\n\
Holdings (Investments) (in Rs)\n\
E=U*N\n\
NAV as on 29-May-26\n\
N\n\
Total Units\n\
U\n\
ICICI PRUDENTIAL PENSION FUND\n\
SCHEME E - TIER I POP\n\
NPS TRUST- A/C HDFC PENSION FUND\n\
MANAGEMENT LIMITED SCHEME C - TIER\n\
I POP\n\
SBI PENSION FUND SCHEME G - TIER I\n\
POP\n\
2300.00\n\
780.00\n\
250.00\n\
100.0000\n\
30.0000\n\
20.0000\n\
23.0000\n\
26.0000\n\
12.5000\n\
Changes made during the selected period\n\
Date\n\
Tier Type\n\
Transaction Type\n\
19-May-26\n\
Tier-1\n\
Change in scheme preference\n\
Transaction Details\n\
Date\n\
Particulars\n\
Withdrawal/ deduction\n\
in units towards\n\
intermediary charges\n\
(Rs)\n\
KOTAK PENSION FUND SCHEME\n\
E - TIER I POP\n\
Amount (Rs)\n\
NAV (Rs)\n\
Units\n\
NPS TRUST- A/C HDFC\n\
PENSION FUND MANAGEMENT\n\
LIMITED SCHEME C - TIER I\n\
POP\n\
Amount (Rs)\n\
NAV (Rs)\n\
Units\n\
KOTAK PENSION FUND SCHEME\n\
G - TIER I POP\n\
Amount (Rs)\n\
NAV (Rs)\n\
Units\n\
01-May-26\n\
Opening Balance\n\
[blank cell]\n\
[blank cell]\n\
[blank cell]\n\
100.0000\n\
[blank cell]\n\
[blank cell]\n\
50.0000\n\
[blank cell]\n\
[blank cell]\n\
20.0000\n\
04-May-26\n\
By Contribution for April,2026\n\
[blank cell]\n\
200.00\n\
20.0000\n\
10.0000\n\
100.00\n\
25.0000\n\
4.0000\n\
50.00\n\
10.0000\n\
5.0000\n\
10-May-26\n\
Billing for Q1, 2026-2027\n\
(3.00)\n\
(1.00)\n\
20.0000\n\
(0.0500)\n\
(1.00)\n\
25.0000\n\
(0.0400)\n\
(1.00)\n\
10.0000\n\
(0.1000)\n\
19-May-26\n\
To Withdrawal On Account of Subscriber Initiated Scheme\n\
Preference Change\n\
[blank cell]\n\
(2199.00)\n\
20.0000\n\
(109.9500)\n\
(599.00)\n\
25.0000\n\
(23.9600)\n\
(249.00)\n\
10.0000\n\
(24.9000)\n\
Date\n\
Particulars\n\
Withdrawal/ deduction\n\
in units towards\n\
intermediary charges\n\
(Rs)\n\
ICICI PRUDENTIAL PENSION\n\
FUND SCHEME E - TIER I\n\
POP\n\
Amount (Rs)\n\
NAV (Rs)\n\
Units\n\
NPS TRUST- A/C HDFC\n\
PENSION FUND MANAGEMENT\n\
LIMITED SCHEME C - TIER I\n\
POP\n\
Amount (Rs)\n\
NAV (Rs)\n\
Units\n\
SBI PENSION FUND SCHEME G\n\
- TIER I POP\n\
Amount (Rs)\n\
NAV (Rs)\n\
Units\n\
21-May-26\n\
By Contribution On Account of Subscriber Initiated\n\
Scheme Preference Change\n\
[blank cell]\n\
2200.00\n\
22.0000\n\
100.0000\n\
0.00\n\
[blank cell]\n\
0.0000\n\
249.00\n\
12.4500\n\
20.0000\n\
31-May-26\n\
Closing Balance\n\
[blank cell]\n\
[blank cell]\n\
100.0000\n\
[blank cell]\n\
30.0000\n\
[blank cell]\n\
20.0000\n\
Note:\n\
1\n\
The 'Investment Details' section gives an overall status\n";

    fn col(rows: &[Vec<String>], label: &str) -> Vec<Vec<String>> {
        rows.iter().filter(|r| r[1] == label).cloned().collect()
    }

    #[test]
    fn recognises_statements() {
        assert!(is_nps_statement(YEARLY_CSV));
        assert!(is_nps_statement(MONTHLY_PDF_TEXT));
        assert!(looks_like_nps_csv(YEARLY_CSV.as_bytes()));
        assert!(!looks_like_nps_csv(
            b"%PDF-1.4 NPS Transaction Statement PRAN"
        ));
        assert!(!is_nps_statement("Date,Symbol,Quantity\n2024-01-01,ABC,1"));
    }

    #[test]
    fn reads_the_yearly_csv() {
        let (headers, rows) = parse_nps_statement(YEARLY_CSV, true);
        assert_eq!(headers.len(), CDSL_HEADERS.len());

        let buys = col(&rows, LABEL_BUY);
        let sells = col(&rows, LABEL_SELL);
        let holdings = col(&rows, HOLDING_BALANCE);

        // SBI: opening 150 units, contributions of 50 and 10; UTI: one of 100.
        assert_eq!(buys.len(), 4);
        let opening = &buys[0];
        assert_eq!(opening[0], "01-Apr-2014");
        assert_eq!(opening[2], "SBI PENSION FUND SCHEME - CENTRAL GOVT");
        assert_eq!(opening[4], "150");
        assert_eq!(opening[5], "10.4");
        assert_eq!(opening[6], "1560");
        assert_eq!(opening[10], NPS_OPENING_PARTICULARS);

        let contribution = &buys[1];
        assert_eq!(contribution[0], "10-May-2014");
        assert_eq!(contribution[4], "50");
        assert_eq!(contribution[5], "10.4");
        assert_eq!(contribution[6], "520");
        assert_eq!(contribution[7], NPS_ACCOUNT);
        assert_eq!(contribution[10], "By Contribution for April2014");

        assert_eq!(sells.len(), 1);
        assert_eq!(sells[0][0], "20-Mar-2015");
        assert_eq!(sells[0][4], "10");
        assert_eq!(sells[0][6], "104");

        assert_eq!(holdings.len(), 2);
        assert_eq!(holdings[0][0], "31-Mar-2015");
        assert_eq!(holdings[0][4], "200");
        assert_eq!(holdings[0][5], "11");
        assert_eq!(holdings[1][2], "UTI PENSION FUND SCHEME - CENTRAL GOVT");
        assert_eq!(holdings[1][4], "100");
        assert_eq!(holdings[1][5], "10.5");
    }

    #[test]
    fn units_add_up_to_the_closing_balance() {
        for (text, csv) in [(YEARLY_CSV, true), (MONTHLY_PDF_TEXT, false)] {
            let (_, rows) = parse_nps_statement(text, csv);
            for holding in col(&rows, HOLDING_BALANCE) {
                let units = |label: &str| -> Decimal {
                    rows.iter()
                        .filter(|r| r[1] == label && r[2] == holding[2])
                        .map(|r| r[4].parse::<Decimal>().unwrap())
                        .sum()
                };
                let net = units(LABEL_BUY) - units(LABEL_SELL);
                assert_eq!(
                    net,
                    holding[4].parse::<Decimal>().unwrap(),
                    "{}",
                    holding[2]
                );
            }
        }
    }

    #[test]
    fn reads_the_monthly_pdf_text() {
        let (_, rows) = parse_nps_statement(MONTHLY_PDF_TEXT, false);
        let buys = col(&rows, LABEL_BUY);
        let sells = col(&rows, LABEL_SELL);
        let holdings = col(&rows, HOLDING_BALANCE);

        // Two opening balances and two contributions.
        assert_eq!(buys.len(), 4);
        assert!(buys
            .iter()
            .any(|r| r[2] == "HDFC PENSION FUND SCHEME C - TIER I"
                && r[0] == "03-Oct-2025"
                && r[4] == "10"
                && r[5] == "20"
                && r[10] == "By Contribution for September,2025"));
        assert!(buys
            .iter()
            .any(|r| r[2] == "ICICI PENSION FUND SCHEME E - TIER I"
                && r[10] == NPS_OPENING_PARTICULARS
                && r[4] == "1134.56"));

        // CRA charges are taken as units.
        assert_eq!(sells.len(), 1);
        assert_eq!(sells[0][2], "ICICI PENSION FUND SCHEME E - TIER I");
        assert_eq!(sells[0][4], "0.1");
        assert_eq!(sells[0][6], "1");
        assert_eq!(sells[0][10], "Billing for Q2 2025-2026");

        assert_eq!(holdings.len(), 2);
        let hdfc = holdings
            .iter()
            .find(|r| r[2] == "HDFC PENSION FUND SCHEME C - TIER I")
            .unwrap();
        assert_eq!(hdfc[0], "31-Oct-2025");
        assert_eq!(hdfc[4], "100");
        assert_eq!(hdfc[5], "20");
    }

    #[test]
    fn a_scheme_switch_is_a_sale_and_a_purchase_of_the_same_value() {
        let text = "NPS Transaction Statement for Tier I Account\n\
PRAN,'999900003333\n\
Transaction Details\n\
SAMPLE OLD\n\
LIC PENSION FUND SCHEME - CENTRAL GOVT\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2020,Opening balance,,,100.0000\n\
15-Jun-2020,To Switch Out,(2000.00),20.0000,(100.0000)\n\
31-Mar-2021,Closing Balance,,,0.0000\n\
ICICI PENSION FUND SCHEME E - TIER I\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2020,Opening balance,,,0.0000\n\
17-Jun-2020,By Switch In,2000.00,25.0000,80.0000\n\
31-Mar-2021,Closing Balance,,,80.0000\n";
        let (_, rows) = parse_nps_statement(text, true);
        let out = col(&rows, LABEL_SELL);
        let into: Vec<_> = col(&rows, LABEL_BUY)
            .into_iter()
            .filter(|r| r[10] != NPS_OPENING_PARTICULARS)
            .collect();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][2], "LIC PENSION FUND SCHEME - CENTRAL GOVT");
        assert_eq!((out[0][4].as_str(), out[0][6].as_str()), ("100", "2000"));
        assert_eq!(out[0][10], "To Switch Out");
        assert_eq!(into.len(), 1);
        assert_eq!(into[0][2], "ICICI PENSION FUND SCHEME E - TIER I");
        assert_eq!((into[0][4].as_str(), into[0][6].as_str()), ("80", "2000"));
        assert_eq!(into[0][10], "By Switch In");
        // The emptied scheme still gets its closing balance of 0.
        let holdings = col(&rows, HOLDING_BALANCE);
        assert!(holdings
            .iter()
            .any(|r| r[2].starts_with("LIC") && r[4] == "0"));
    }

    #[test]
    fn a_year_split_from_the_description_stays_in_it() {
        // An unquoted comma in the CSV, and a PDF description wrapped onto a
        // second line, both leave the year on its own before the amount.
        let csv = "NPS Transaction Statement for Tier I Account\n\
PRAN,'999900004444\n\
Transaction Details\n\
SBI PENSION FUND SCHEME E - TIER I\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2025,Opening balance,,,0.0000\n\
03-Oct-2025,By Contribution for September,2025.,300.00,30.0000,10.0000\n\
31-Mar-2026,Closing Balance,,,10.0000\n";
        let pdf = "NPS Transaction Statement for Tier I Account\nPRAN\n999900004444\n\
Transaction Details\nSBI PENSION FUND SCHEME E - TIER I\nDate\nDescription\nAmount\nNAV\nUnits\n\
01-Oct-25\nOpening Balance\n0.0000\n03-Oct-25\nBy Contribution for September\n2025\n\
300.00\n30.0000\n10.0000\n31-Oct-25\nClosing Balance\n10.0000\n";
        for (text, is_csv) in [(csv, true), (pdf, false)] {
            let (_, rows) = parse_nps_statement(text, is_csv);
            let buys = col(&rows, LABEL_BUY);
            assert_eq!(buys.len(), 1, "{is_csv}");
            assert_eq!(buys[0][4], "10");
            assert_eq!(buys[0][5], "30");
            assert_eq!(buys[0][6], "300");
            assert_eq!(buys[0][10], "By Contribution for September,2025");
        }
    }

    #[test]
    fn a_repeated_page_header_does_not_start_a_scheme() {
        let pdf = "NPS Transaction Statement for Tier I Account\nPRAN\n999900005555\n\
Transaction Details\nICICI PENSION FUND SCHEME E - TIER I POP\nDate\nDescription\nAmount\nNAV\nUnits\n\
01-Oct-25\nOpening Balance\n10.0000\n03-Oct-25\nBy Contribution for September,2025\n\
100.00\n10.0000\n10.0000\n\
NPS Transaction Statement for Tier I Account\nPage 2 of 4\nDate\nDescription\nAmount\nNAV\nUnits\n\
17-Oct-25\nBy Contribution for September,2025\n50.00\n10.0000\n5.0000\n\
31-Oct-25\nClosing Balance\n25.0000\n";
        let (_, rows) = parse_nps_statement(pdf, false);
        assert!(rows
            .iter()
            .all(|r| r[2] == "ICICI PENSION FUND SCHEME E - TIER I"));
        assert_eq!(col(&rows, HOLDING_BALANCE)[0][4], "25");
        assert_eq!(col(&rows, LABEL_BUY).len(), 3);
    }

    #[test]
    fn rows_with_a_blank_cell_keep_their_units() {
        // A switch with no amount, and one with no NAV: the units still count.
        let csv = "NPS Transaction Statement for Tier I Account\n\
PRAN,'999900006666\n\
Transaction Details\n\
UTI PENSION FUND SCHEME - CENTRAL GOVT\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2020,Opening balance,,,0.0000\n\
10-May-2020,By Contribution for April2020.,1000.00,20.0000,50.0000\n\
15-Jun-2020,To Switch Out,,20.0000,(20.0000)\n\
16-Jun-2020,To Switch Out,(600.00),,(30.0000)\n\
31-Mar-2021,Closing Balance,,,0.0000\n";
        let (_, rows) = parse_nps_statement(csv, true);
        let sells = col(&rows, LABEL_SELL);
        assert_eq!(sells.len(), 2);
        assert_eq!(
            (
                sells[0][4].as_str(),
                sells[0][5].as_str(),
                sells[0][6].as_str()
            ),
            ("20", "20", "400")
        );
        assert_eq!(
            (
                sells[1][4].as_str(),
                sells[1][5].as_str(),
                sells[1][6].as_str()
            ),
            ("30", "20", "600")
        );
    }

    #[test]
    fn the_closing_nav_survives_a_summary_spelled_differently() {
        // Names the reader can't normalise, spelled with other spacing in the
        // summary than in the table.
        let csv = "NPS Transaction Statement for Tier I Account\n\
PRAN,'999900007777\n\
Investment Details - Scheme Wise Summary\n\
Particulars,Scheme wise Value of your Holdings (in Rs),Total Units ( U ),NAV ( N ),\n\
NEWCO PENSIONFUND SCHEME X TIER I,330.00,30.0000,11.0000,\n\
Transaction Details\n\
NEWCO PENSION FUND SCHEME X TIER I\n\
Date,Description,Amount (in Rs),NAV,Units\n\
01-Apr-2020,Opening balance,,,0.0000\n\
10-May-2020,By Contribution,300.00,10.0000,30.0000\n\
31-Mar-2021,Closing Balance,,,30.0000\n";
        let (_, rows) = parse_nps_statement(csv, true);
        let holding = &col(&rows, HOLDING_BALANCE)[0];
        assert_eq!(holding[5], "11");
    }

    #[test]
    fn reads_dates_in_both_forms() {
        assert_eq!(
            statement_date("11-May-2010").as_deref(),
            Some("11-May-2010")
        );
        assert_eq!(statement_date("02-NOV-26").as_deref(), Some("02-Nov-2026"));
        assert_eq!(statement_date("2-Nov-2026").as_deref(), Some("02-Nov-2026"));
        assert_eq!(statement_date("Nov 30, 2026"), None);
        assert_eq!(statement_date("1,984.1283"), None);
    }

    #[test]
    fn csv_fields_handle_quotes_and_the_pran_apostrophe() {
        assert_eq!(
            csv_fields("PRAN,'999900001111"),
            vec!["PRAN".to_string(), "999900001111".to_string()]
        );
        assert_eq!(
            csv_fields("\"A, B\",1,\"say \"\"hi\"\"\""),
            vec![
                "A, B".to_string(),
                "1".to_string(),
                "say \"hi\"".to_string()
            ]
        );
    }

    #[test]
    fn tells_the_side_by_side_layout() {
        assert!(is_side_by_side_layout(SIDE_BY_SIDE_PDF_TEXT));
        assert!(!is_side_by_side_layout(MONTHLY_PDF_TEXT));
        assert!(!is_side_by_side_layout(YEARLY_CSV));
    }

    #[test]
    fn reads_the_side_by_side_layout() {
        let (_, rows) = parse_nps_statement(SIDE_BY_SIDE_PDF_TEXT, false);
        let kotak_e = "KOTAK PENSION FUND SCHEME E - TIER I";
        let hdfc_c = "HDFC PENSION FUND SCHEME C - TIER I";
        let icici_e = "ICICI PENSION FUND SCHEME E - TIER I";

        let openings: Vec<_> = rows
            .iter()
            .filter(|r| r[10] == NPS_OPENING_PARTICULARS)
            .collect();
        assert_eq!(openings.len(), 3);
        assert_eq!(openings[0][2], kotak_e);
        assert_eq!(openings[0][4], "100");
        assert_eq!(openings[0][5], "20");
        assert_eq!(openings[1][2], hdfc_c);
        assert_eq!(openings[1][4], "50");

        let of = |scheme: &str, label: &str| -> Vec<Vec<String>> {
            rows.iter()
                .filter(|r| r[2] == scheme && r[1] == label && r[10] != NPS_OPENING_PARTICULARS)
                .cloned()
                .collect()
        };
        // Contribution, then the charges and the switch out, per scheme.
        let buys = of(kotak_e, LABEL_BUY);
        assert_eq!(buys.len(), 1);
        assert_eq!(buys[0][0], "04-May-2026");
        assert_eq!(
            (
                buys[0][4].as_str(),
                buys[0][5].as_str(),
                buys[0][6].as_str()
            ),
            ("10", "20", "200")
        );
        assert_eq!(buys[0][10], "By Contribution for April,2026");
        let sells = of(kotak_e, LABEL_SELL);
        assert_eq!(sells.len(), 2);
        assert_eq!((sells[0][4].as_str(), sells[0][6].as_str()), ("0.05", "1"));
        assert_eq!(sells[0][10], "Billing for Q1, 2026-2027");
        assert_eq!(sells[1][4], "109.95");
        assert_eq!(
            sells[1][10],
            "To Withdrawal On Account of Subscriber Initiated Scheme Preference Change"
        );

        // The switch in; a scheme in both tables keeps one list, and its
        // zero row in the second table adds nothing.
        let icici = of(icici_e, LABEL_BUY);
        assert_eq!(icici.len(), 1);
        assert_eq!((icici[0][4].as_str(), icici[0][5].as_str()), ("100", "22"));
        assert_eq!(of(hdfc_c, LABEL_BUY).len(), 1);
        assert_eq!(of(hdfc_c, LABEL_SELL).len(), 2);

        // Closing balances only for the schemes held at the end, at the
        // summary's NAV (matched by units).
        let holdings = col(&rows, HOLDING_BALANCE);
        let held: Vec<_> = holdings
            .iter()
            .map(|r| (r[2].as_str(), r[4].as_str(), r[5].as_str()))
            .collect();
        assert_eq!(
            held,
            vec![
                (hdfc_c, "30", "26"),
                (icici_e, "100", "23"),
                ("SBI PENSION FUND SCHEME G - TIER I", "20", "12.5"),
            ]
        );
        assert_eq!(holdings[0][0], "31-May-2026");
    }

    #[test]
    fn side_by_side_units_add_up() {
        let (_, rows) = parse_nps_statement(SIDE_BY_SIDE_PDF_TEXT, false);
        let units = |scheme: &str, label: &str| -> Decimal {
            rows.iter()
                .filter(|r| r[2] == scheme && r[1] == label)
                .map(|r| r[4].parse::<Decimal>().unwrap())
                .sum()
        };
        let schemes: std::collections::BTreeSet<_> = rows.iter().map(|r| r[2].clone()).collect();
        for scheme in schemes {
            let closing = units(&scheme, HOLDING_BALANCE);
            assert_eq!(
                units(&scheme, LABEL_BUY) - units(&scheme, LABEL_SELL),
                closing,
                "{scheme}"
            );
        }
    }

    #[test]
    fn blank_cells_do_not_disturb_the_newer_layout() {
        let with_blanks: String = MONTHLY_PDF_TEXT
            .lines()
            .flat_map(|l| {
                if is_date(l) {
                    vec![l, BLANK_CELL]
                } else {
                    vec![l]
                }
            })
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(
            parse_nps_statement(&with_blanks, false),
            parse_nps_statement(MONTHLY_PDF_TEXT, false)
        );
    }

    /// The side-by-side fixture with one row's lines replaced.
    fn side_by_side_with(from: &str, to: &str) -> String {
        assert!(SIDE_BY_SIDE_PDF_TEXT.contains(from), "{from}");
        SIDE_BY_SIDE_PDF_TEXT.replacen(from, to, 1)
    }

    #[test]
    fn side_by_side_joins_a_wrapped_year() {
        let text = side_by_side_with(
            "By Contribution for April,2026\n",
            "By Contribution for April,\n2026\n",
        );
        assert!(side_by_side_unread_rows(&text).is_empty());
        assert_eq!(
            parse_nps_statement(&text, false),
            parse_nps_statement(SIDE_BY_SIDE_PDF_TEXT, false)
        );
    }

    #[test]
    fn side_by_side_splits_mixed_balance_cells_and_dashes() {
        // Closing balance with one scheme's blank drawn twice, another's once,
        // and a dash for a blank.
        let blank = BLANK_CELL;
        let text = side_by_side_with(
            &format!("Closing Balance\n{blank}\n{blank}\n100.0000\n{blank}\n30.0000\n{blank}\n20.0000\n"),
            &format!("Closing Balance\n{blank}\n{blank}\n{blank}\n100.0000\n--\n30.0000\n{blank}\n{blank}\n20.0000\n"),
        );
        assert!(side_by_side_unread_rows(&text).is_empty());
        assert_eq!(
            parse_nps_statement(&text, false),
            parse_nps_statement(SIDE_BY_SIDE_PDF_TEXT, false)
        );
    }

    #[test]
    fn side_by_side_reports_rows_it_cannot_split() {
        // A contribution missing one cell.
        let text = side_by_side_with(
            "200.00\n20.0000\n10.0000\n100.00\n25.0000\n4.0000\n",
            "200.00\n20.0000\n10.0000\n100.00\n4.0000\n",
        );
        assert_eq!(
            side_by_side_unread_rows(&text),
            vec!["04-May-2026 By Contribution for April,2026".to_string()]
        );
        assert!(side_by_side_unread_rows(SIDE_BY_SIDE_PDF_TEXT).is_empty());
        assert!(side_by_side_unread_rows(MONTHLY_PDF_TEXT).is_empty());
    }

    #[test]
    fn side_by_side_summary_must_add_up() {
        // A stray number makes the summary unusable; the closing NAV then
        // comes from the table.
        let text = side_by_side_with("12.5000\nChanges made", "12.5000\n7\nChanges made");
        let (_, rows) = parse_nps_statement(&text, false);
        let hdfc = col(&rows, HOLDING_BALANCE)
            .into_iter()
            .find(|r| r[2] == "HDFC PENSION FUND SCHEME C - TIER I")
            .unwrap();
        assert_eq!(hdfc[5], "25");
    }

    #[test]
    fn the_yearly_csv_is_never_read_side_by_side() {
        let csv = "NPS Transaction Statement for Tier I Account\nPRAN,'999900004444\n\
Transaction Details\nDate,Particulars,SCHEME E - TIER I,,\n\
01-Apr-2024,Opening balance,,,100.0000\n";
        assert!(parse_nps_statement(csv, true).1.is_empty());
    }
}
