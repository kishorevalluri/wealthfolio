import { useSettingsContext } from "@/lib/settings-provider";

interface RegionSettings {
  formattingRegion?: string | null;
  baseCurrency?: string | null;
}

/**
 * India features (the Tax page, NSE corporate actions, Indian statement help)
 * show when the region is India or the base currency is the rupee.
 */
export function isIndiaSettings(settings: RegionSettings | null | undefined): boolean {
  return settings?.formattingRegion === "IN" || settings?.baseCurrency === "INR";
}

export function useIsIndia(): boolean {
  const { settings } = useSettingsContext();
  return isIndiaSettings(settings);
}
