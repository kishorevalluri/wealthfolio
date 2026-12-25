// Health Center Commands
import type { AccountStatementBalances, FixAction, HealthConfig, HealthStatus } from "@/lib/types";
import { invoke } from "./platform";

/**
 * Get current health status (cached or fresh check).
 */
export const getHealthStatus = async (): Promise<HealthStatus> => {
  const clientTimezone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  return invoke<HealthStatus>("get_health_status", { clientTimezone });
};

/**
 * Run health checks and return fresh status.
 */
export const runHealthChecks = async (): Promise<HealthStatus> => {
  const clientTimezone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  return invoke<HealthStatus>("run_health_checks", { clientTimezone });
};

/**
 * Dismiss a health issue.
 */
export const dismissHealthIssue = async (issueId: string, dataHash: string): Promise<void> => {
  return invoke<void>("dismiss_health_issue", { issueId, dataHash });
};

/**
 * Restore a dismissed health issue.
 */
export const restoreHealthIssue = async (issueId: string): Promise<void> => {
  return invoke<void>("restore_health_issue", { issueId });
};

/**
 * Get list of dismissed issue IDs.
 */
export const getDismissedHealthIssues = async (): Promise<string[]> => {
  return invoke<string[]>("get_dismissed_health_issues");
};

/**
 * Execute a fix action.
 */
export const executeHealthFix = async (action: FixAction): Promise<void> => {
  return invoke<void>("execute_health_fix", { action });
};

/**
 * Get health configuration.
 */
export const getHealthConfig = async (): Promise<HealthConfig> => {
  return invoke<HealthConfig>("get_health_config");
};

/**
 * Update health configuration.
 */
export const updateHealthConfig = async (config: HealthConfig): Promise<void> => {
  return invoke<void>("update_health_config", { config });
};

/**
 * Store a depository statement's closing balances, one entry per account, so
 * the Health Center can flag differences (such as shares moved between your
 * own demat accounts). Each account keeps its latest statement.
 */
export const saveStatementBalances = async (
  statements: AccountStatementBalances[],
): Promise<void> => {
  return invoke<void>("save_statement_balances", { statements });
};
