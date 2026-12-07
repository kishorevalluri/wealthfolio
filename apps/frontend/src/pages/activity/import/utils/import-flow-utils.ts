import type { ParseConfig } from "../context";

export function mergeDetectedParseConfig(
  currentConfig: ParseConfig,
  detectedConfig?: Partial<ParseConfig>,
): ParseConfig {
  return {
    ...currentConfig,
    ...(detectedConfig ?? {}),
    // The parser reports the delimiter it used for this file. Keep the requested one so
    // "auto" still detects the delimiter of the next file.
    delimiter: currentConfig.delimiter,
  };
}

export function shouldUseSavedHoldingsMapping(suppressLinkedTemplate: boolean): boolean {
  return !suppressLinkedTemplate;
}

/** PDF statements and Excel reports are parsed by the backend, not as CSV. */
export function isStatementFile(name: string): boolean {
  return /\.(pdf|xlsx|xls|ods)$/i.test(name);
}
