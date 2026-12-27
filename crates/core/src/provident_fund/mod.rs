//! Employees' Provident Fund (EPF) and Public Provident Fund (PPF) accounts.
//!
//! Each EPF member ID or PPF account is an account of type `EPF` or `PPF`.
//! Contributions are deposits, credited interest is INTEREST, withdrawals
//! and transfers out are what they say. Between the yearly credits the
//! service keeps an estimate of the interest earned so far (see
//! [`interest`]).

pub mod interest;
pub mod rates;
pub mod service;
pub mod tax;

pub use interest::{
    estimate_uncredited_interest, CashMovement, InterestEstimate, ProvidentFundKind,
};
pub use service::{
    is_interest_estimate, plan_estimates, provident_fund_kind, run_periodic_estimate_refresh,
    EstimatePlan, ProvidentFundService, PF_ESTIMATE_SOURCE,
};
pub use tax::{
    summarize_provident_fund, IndianProvidentFundSummary, EPF_EMPLOYEE_SUBTYPE,
    EPF_EMPLOYER_SUBTYPE, EPF_VPF_SUBTYPE, PF_OPENING_BALANCE_SUBTYPE,
};
