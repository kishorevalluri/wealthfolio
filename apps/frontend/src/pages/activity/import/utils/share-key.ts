/**
 * The issuer and security type of an Indian share's ISIN (`INE`, issuer code,
 * `01`). A split or face value change renumbers only what follows.
 */
export function shareKey(isin: string | undefined): string | undefined {
  const value = isin?.trim().toUpperCase();
  return value && /^INE[A-Z0-9]{4}01[A-Z0-9]{3}$/.test(value) ? value.slice(0, 9) : undefined;
}
