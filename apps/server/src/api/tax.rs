use std::sync::Arc;

use crate::{error::ApiResult, main_lib::AppState};
use axum::{
    extract::Query,
    routing::{get, post, put},
    Json, Router,
};
use chrono::Datelike;
use wealthfolio_core::{
    accounts::AccountServiceTrait,
    corporate_actions::{
        known_merger_proposals_for_active_accounts,
        nse_corporate_action_proposals_for_active_accounts, CorporateActionProposals,
    },
    exports::{format_records, ExportFileFormat},
    lots::{
        build_cleartax_workbook, build_indian_report_workbook, cleartax_file_name,
        compute_indian_harvest_plan, compute_indian_report, compute_indian_tax_summary,
        earlier_year_losses_for_scope, earlier_year_losses_view, fill_missing_fmv_2018,
        indian_report_file_name, indian_today, save_earlier_year_losses_input, to_schedule_cg_rows,
        EarlierYearLosses, EarlierYearLossesInput, EarlierYearLossesView, Fmv2018FillResult,
        IndianHarvestPlan, IndianReport, IndianTaxYearSummary,
    },
    portfolios::AccountScope,
};

#[derive(serde::Deserialize)]
pub struct IndianTaxSummaryQuery {
    #[serde(rename = "accountId")]
    pub account_id: Option<String>,
    #[serde(rename = "financialYear")]
    pub financial_year: Option<i32>,
}

#[derive(serde::Deserialize)]
pub struct IndianTaxSummaryBody {
    pub filter: Option<AccountScope>,
    #[serde(rename = "financialYear")]
    pub financial_year: Option<i32>,
}

fn resolve_tax_accounts(
    state: &AppState,
    filter: Option<&AccountScope>,
    single_account_id: Option<&str>,
) -> ApiResult<Vec<String>> {
    if let Some(account_id) = single_account_id {
        return Ok(vec![account_id.to_string()]);
    }

    match filter {
        None => {
            let accounts = state.account_service.get_active_accounts()?;
            Ok(accounts.into_iter().map(|a| a.id).collect())
        }
        Some(scope) => {
            let base = state
                .base_currency
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let resolved = state
                .portfolio_service
                .resolve_account_scope(scope, &base)
                .map_err(crate::error::ApiError::from)?;
            Ok(resolved.account_ids)
        }
    }
}

/// The earlier-year losses typed in for a scope (Section 74), if any.
fn earlier_losses(
    state: &AppState,
    filter: Option<&AccountScope>,
) -> ApiResult<Option<EarlierYearLosses>> {
    Ok(earlier_year_losses_for_scope(
        state.settings_service.as_ref(),
        filter,
    )?)
}

fn default_financial_year() -> i32 {
    let now = chrono::Utc::now();
    if now.month() >= 4 {
        now.year()
    } else {
        now.year() - 1
    }
}

/// GET /tax/indian/summary?accountId=...&financialYear=...
async fn get_indian_tax_summary_get(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Query(q): Query<IndianTaxSummaryQuery>,
) -> ApiResult<Json<IndianTaxYearSummary>> {
    let account_ids = resolve_tax_accounts(&state, None, q.account_id.as_deref())?;
    let scope = q
        .account_id
        .clone()
        .map(|account_id| AccountScope::Account { account_id });
    let earlier = earlier_losses(&state, scope.as_ref())?;
    if account_ids.is_empty() {
        return Ok(Json(IndianTaxYearSummary::default()));
    }

    let fy = q.financial_year.unwrap_or_else(default_financial_year);
    let summary = compute_indian_tax_summary(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        &account_ids,
        fy,
        earlier.as_ref(),
    )
    .await?;

    Ok(Json(summary))
}

/// POST /tax/indian/summary/query
async fn get_indian_tax_summary_post(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Json(body): Json<IndianTaxSummaryBody>,
) -> ApiResult<Json<IndianTaxYearSummary>> {
    let account_ids = resolve_tax_accounts(&state, body.filter.as_ref(), None)?;
    let earlier = earlier_losses(&state, body.filter.as_ref())?;
    if account_ids.is_empty() {
        return Ok(Json(IndianTaxYearSummary::default()));
    }

    let fy = body.financial_year.unwrap_or_else(default_financial_year);
    let summary = compute_indian_tax_summary(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        &account_ids,
        fy,
        earlier.as_ref(),
    )
    .await?;

    Ok(Json(summary))
}

/// GET /tax/indian/schedule-cg/export?financialYear=...
async fn export_schedule_cg(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Query(q): Query<IndianTaxSummaryQuery>,
) -> ApiResult<axum::response::Response> {
    use axum::http::header;
    use axum::response::IntoResponse;

    let account_ids = resolve_tax_accounts(&state, None, q.account_id.as_deref())?;
    let scope = q
        .account_id
        .clone()
        .map(|account_id| AccountScope::Account { account_id });
    let earlier = earlier_losses(&state, scope.as_ref())?;
    let fy = q.financial_year.unwrap_or_else(default_financial_year);

    let summary = compute_indian_tax_summary(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        &account_ids,
        fy,
        earlier.as_ref(),
    )
    .await?;

    let rows = to_schedule_cg_rows(&summary);
    let content = format_records(&rows, ExportFileFormat::Csv)
        .map_err(crate::error::ApiError::from)?
        .unwrap_or_default();

    let filename = format!("schedule_cg_fy{}_{}.csv", fy, fy + 1);

    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{}\"", filename),
            ),
        ],
        content,
    )
        .into_response())
}

/// POST /tax/indian/schedule-cg/export/query
async fn export_schedule_cg_post(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Json(body): Json<IndianTaxSummaryBody>,
) -> ApiResult<axum::response::Response> {
    use axum::http::header;
    use axum::response::IntoResponse;

    let account_ids = resolve_tax_accounts(&state, body.filter.as_ref(), None)?;
    let earlier = earlier_losses(&state, body.filter.as_ref())?;
    let fy = body.financial_year.unwrap_or_else(default_financial_year);

    let summary = compute_indian_tax_summary(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        &account_ids,
        fy,
        earlier.as_ref(),
    )
    .await?;

    let rows = to_schedule_cg_rows(&summary);
    let content = format_records(&rows, ExportFileFormat::Csv)
        .map_err(crate::error::ApiError::from)?
        .unwrap_or_default();

    let filename = format!("schedule_cg_fy{}_{}.csv", fy, fy + 1);

    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{}\"", filename),
            ),
        ],
        content,
    )
        .into_response())
}

#[derive(serde::Deserialize)]
pub struct IndianClearTaxBody {
    pub filter: Option<AccountScope>,
    #[serde(rename = "financialYear")]
    pub financial_year: Option<i32>,
    /// 0-based part when the year needs more than one 5,000-row file.
    pub part: Option<usize>,
}

/// POST /tax/indian/cleartax/export/query
async fn export_cleartax_post(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Json(body): Json<IndianClearTaxBody>,
) -> ApiResult<axum::response::Response> {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;

    let account_ids = resolve_tax_accounts(&state, body.filter.as_ref(), None)?;
    let earlier = earlier_losses(&state, body.filter.as_ref())?;
    let fy = body.financial_year.unwrap_or_else(default_financial_year);
    let summary = compute_indian_tax_summary(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        &account_ids,
        fy,
        earlier.as_ref(),
    )
    .await?;

    let part = body.part.unwrap_or(0);
    let Some(content) = build_cleartax_workbook(&summary, part)? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let filename = cleartax_file_name(fy, part, summary.cleartax_files);

    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", filename),
            ),
        ],
        content,
    )
        .into_response())
}

/// POST /corporate-actions/nse/proposals
///
/// Asks NSE for the corporate actions of every share the active accounts
/// hold and returns the bonuses, splits and (from `dividendsSince`)
/// dividends still missing from them.
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NseProposalsBody {
    /// Propose dividends with ex-dates from this day (YYYY-MM-DD).
    pub dividends_since: Option<chrono::NaiveDate>,
}

async fn get_nse_corporate_action_proposals(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    body: Option<Json<NseProposalsBody>>,
) -> ApiResult<Json<CorporateActionProposals>> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let proposals = nse_corporate_action_proposals_for_active_accounts(
        state.account_service.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        body.dividends_since,
    )
    .await?;
    Ok(Json(proposals))
}

/// POST /corporate-actions/mergers/proposals: conversions for companies in
/// the built-in merger list (local data only, no request to NSE).
async fn get_known_merger_proposals(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
) -> ApiResult<Json<CorporateActionProposals>> {
    let proposals = known_merger_proposals_for_active_accounts(
        state.account_service.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
    )
    .await?;
    Ok(Json(proposals))
}

#[derive(serde::Deserialize, Default)]
pub struct IndianHarvestBody {
    pub filter: Option<AccountScope>,
}

/// POST /tax/indian/harvest/query: what to sell before 31 March.
async fn get_indian_harvest_plan(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    body: Option<Json<IndianHarvestBody>>,
) -> ApiResult<Json<IndianHarvestPlan>> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let account_ids = resolve_tax_accounts(&state, body.filter.as_ref(), None)?;
    let earlier = earlier_losses(&state, body.filter.as_ref())?;
    let plan = compute_indian_harvest_plan(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        state.quote_service.as_ref(),
        &account_ids,
        indian_today(),
        earlier.as_ref(),
    )
    .await?;
    Ok(Json(plan))
}

async fn indian_report(state: &AppState, body: IndianTaxSummaryBody) -> ApiResult<IndianReport> {
    let account_ids = resolve_tax_accounts(state, body.filter.as_ref(), None)?;
    let earlier = earlier_losses(state, body.filter.as_ref())?;
    let accounts = state.account_service.get_accounts_by_ids(&account_ids)?;
    let base = state
        .base_currency
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let fy = body.financial_year.unwrap_or_else(default_financial_year);
    Ok(compute_indian_report(
        state.holdings_service.as_ref(),
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.account_service.as_ref(),
        state.quote_service.as_ref(),
        &accounts,
        &base,
        fy,
        indian_today(),
        earlier.as_ref(),
    )
    .await?)
}

/// POST /tax/indian/report/query: the portfolio and tax report of a year.
async fn get_indian_report(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Json(body): Json<IndianTaxSummaryBody>,
) -> ApiResult<Json<IndianReport>> {
    Ok(Json(indian_report(&state, body).await?))
}

/// POST /tax/indian/report/export/query: the report as an Excel workbook.
async fn export_indian_report(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Json(body): Json<IndianTaxSummaryBody>,
) -> ApiResult<axum::response::Response> {
    use axum::http::header;
    use axum::response::IntoResponse;

    let report = indian_report(&state, body).await?;
    let content = build_indian_report_workbook(&report)?;
    let filename = indian_report_file_name(report.fy_start_year);
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", filename),
            ),
        ],
        content,
    )
        .into_response())
}

/// POST /tax/indian/fmv-2018/fill: sets missing 31 Jan 2018 values from
/// stored prices.
async fn fill_fmv_2018(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
) -> ApiResult<Json<Fmv2018FillResult>> {
    let result = fill_missing_fmv_2018(
        state.lots_repository.as_ref(),
        state.asset_service.as_ref(),
        state.activity_service.as_ref(),
        state.quote_service.as_ref(),
    )
    .await?;
    Ok(Json(result))
}

#[derive(serde::Deserialize, Default)]
pub struct EarlierLossesQueryBody {
    pub filter: Option<AccountScope>,
}

/// POST /tax/indian/earlier-losses/query: the losses typed in from a return
/// for a scope.
async fn get_earlier_losses(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    body: Option<Json<EarlierLossesQueryBody>>,
) -> ApiResult<Json<EarlierYearLossesView>> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    Ok(Json(earlier_year_losses_view(
        state.settings_service.as_ref(),
        body.filter.as_ref(),
    )?))
}

/// PUT /tax/indian/earlier-losses: saves them (no losses clears them).
async fn save_earlier_losses(
    axum::Extension(state): axum::Extension<Arc<AppState>>,
    Json(body): Json<EarlierYearLossesInput>,
) -> ApiResult<Json<EarlierYearLossesView>> {
    Ok(Json(
        save_earlier_year_losses_input(state.settings_service.as_ref(), body).await?,
    ))
}

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route(
            "/corporate-actions/nse/proposals",
            post(get_nse_corporate_action_proposals),
        )
        .route(
            "/corporate-actions/mergers/proposals",
            post(get_known_merger_proposals),
        )
        .route("/tax/indian/fmv-2018/fill", post(fill_fmv_2018))
        .route("/tax/indian/earlier-losses/query", post(get_earlier_losses))
        .route("/tax/indian/earlier-losses", put(save_earlier_losses))
        .route("/tax/indian/summary", get(get_indian_tax_summary_get))
        .route(
            "/tax/indian/summary/query",
            post(get_indian_tax_summary_post),
        )
        .route("/tax/indian/harvest/query", post(get_indian_harvest_plan))
        .route("/tax/indian/report/query", post(get_indian_report))
        .route(
            "/tax/indian/report/export/query",
            post(export_indian_report),
        )
        .route("/tax/indian/schedule-cg/export", get(export_schedule_cg))
        .route(
            "/tax/indian/schedule-cg/export/query",
            post(export_schedule_cg_post),
        )
        .route(
            "/tax/indian/cleartax/export/query",
            post(export_cleartax_post),
        )
}
