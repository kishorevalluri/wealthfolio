import {
  deleteGmailImportSettings,
  fetchGmailContractNotes,
  getGmailImportSettings,
  saveGmailImportSettings,
  type GmailBroker,
  type GmailFetchResult,
} from "@/adapters";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button } from "@wealthfolio/ui/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@wealthfolio/ui/components/ui/dialog";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { Input } from "@wealthfolio/ui/components/ui/input";
import { Label } from "@wealthfolio/ui/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@wealthfolio/ui/components/ui/select";
import { useState } from "react";
import { useTranslation } from "react-i18next";

import { GMAIL_BROKERS, guessGmailBroker } from "../utils/gmail-contract-notes";

const SETTINGS_KEY = ["gmail-import-settings"];
const APP_PASSWORD_URL = "https://myaccount.google.com/apppasswords";

export interface GmailFetchDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Name of the account being imported into; picks the broker. */
  accountName?: string | null;
  /** Called with the fetched mails once at least one PDF came back. */
  onFetched: (result: GmailFetchResult, broker: GmailBroker) => void;
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function GmailFetchDialog({
  open,
  onOpenChange,
  accountName,
  onFetched,
}: GmailFetchDialogProps) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const {
    data: settings,
    isLoading,
    error: loadError,
  } = useQuery({
    queryKey: SETTINGS_KEY,
    queryFn: getGmailImportSettings,
    enabled: open,
  });

  const [editing, setEditing] = useState(false);
  const [email, setEmail] = useState("");
  const [appPassword, setAppPassword] = useState("");
  const [query, setQuery] = useState("");
  const [npsQuery, setNpsQuery] = useState("");
  const [broker, setBroker] = useState<GmailBroker | null>(null);
  const [since, setSince] = useState("");
  const [message, setMessage] = useState<string | null>(null);

  const shownMessage = message ?? (loadError ? errorMessage(loadError) : null);
  const effectiveBroker = broker ?? guessGmailBroker(accountName) ?? "zerodha";
  const showForm = editing || (!isLoading && !settings?.hasPassword);

  const startEditing = () => {
    setEmail(settings?.email ?? "");
    setAppPassword("");
    setQuery(settings?.query ?? "");
    setNpsQuery(settings?.npsQuery ?? "");
    setMessage(null);
    setEditing(true);
  };

  const saveMutation = useMutation({
    mutationFn: () =>
      saveGmailImportSettings({
        email,
        appPassword: appPassword || null,
        query: query || null,
        npsQuery: npsQuery || null,
      }),
    onSuccess: (saved) => {
      queryClient.setQueryData(SETTINGS_KEY, saved);
      setAppPassword("");
      setEditing(false);
      setMessage(null);
    },
    onError: (err) => setMessage(errorMessage(err)),
  });

  const removeMutation = useMutation({
    mutationFn: deleteGmailImportSettings,
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: SETTINGS_KEY });
      setEmail("");
      setAppPassword("");
      setQuery("");
      setNpsQuery("");
      setEditing(false);
      setMessage(null);
    },
    onError: (err) => setMessage(errorMessage(err)),
  });

  const fetchMutation = useMutation({
    mutationFn: () => fetchGmailContractNotes(effectiveBroker, since || null),
    onSuccess: (result) => {
      void queryClient.invalidateQueries({ queryKey: SETTINGS_KEY });
      if (result.attachments.length === 0) {
        setMessage(t("activity:import.gmail.nothingNew", { date: result.since }));
        return;
      }
      setMessage(null);
      onFetched(result, effectiveBroker);
    },
    onError: (err) => setMessage(errorMessage(err)),
  });

  const busy = saveMutation.isPending || removeMutation.isPending || fetchMutation.isPending;
  const lastFetched = settings?.lastFetchedOn?.[effectiveBroker];

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      setEditing(false);
      setMessage(null);
      setSince("");
    }
    onOpenChange(next);
  };

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <div className="flex items-center gap-2">
            <div className="bg-muted flex h-9 w-9 items-center justify-center rounded-full">
              <Icons.Mail className="h-4 w-4" />
            </div>
            <DialogTitle>{t("activity:import.gmail.title")}</DialogTitle>
          </div>
          <DialogDescription>{t("activity:import.gmail.description")}</DialogDescription>
        </DialogHeader>

        {isLoading ? (
          <div className="flex justify-center py-6">
            <Icons.Spinner className="h-5 w-5 animate-spin" />
          </div>
        ) : showForm ? (
          <form
            className="space-y-3"
            onSubmit={(e) => {
              e.preventDefault();
              saveMutation.mutate();
            }}
          >
            <div className="space-y-1.5">
              <Label htmlFor="gmail-address" className="text-xs">
                {t("activity:import.gmail.address")}
              </Label>
              <Input
                id="gmail-address"
                type="email"
                autoComplete="email"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                placeholder="you@gmail.com"
                disabled={busy}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="gmail-app-password" className="text-xs">
                {t("activity:import.gmail.appPassword")}
              </Label>
              <Input
                id="gmail-app-password"
                type="password"
                autoComplete="off"
                value={appPassword}
                onChange={(e) => setAppPassword(e.target.value)}
                placeholder={
                  settings?.hasPassword
                    ? t("activity:import.gmail.appPasswordKeep")
                    : "xxxx xxxx xxxx xxxx"
                }
                disabled={busy}
              />
              <p className="text-muted-foreground text-xs leading-relaxed">
                {t("activity:import.gmail.appPasswordHelp")}{" "}
                <a
                  href={APP_PASSWORD_URL}
                  target="_blank"
                  rel="noreferrer"
                  className="text-foreground underline"
                >
                  {t("activity:import.gmail.appPasswordLink")}
                </a>
              </p>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="gmail-query" className="text-xs">
                {t("activity:import.gmail.search")}
              </Label>
              <Input
                id="gmail-query"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={settings?.defaultQuery}
                disabled={busy}
              />
              <p className="text-muted-foreground text-xs">
                {t("activity:import.gmail.searchHelp")}
              </p>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="gmail-nps-query" className="text-xs">
                {t("activity:import.gmail.npsSearch")}
              </Label>
              <Input
                id="gmail-nps-query"
                value={npsQuery}
                onChange={(e) => setNpsQuery(e.target.value)}
                placeholder={settings?.defaultNpsQuery}
                disabled={busy}
              />
              <p className="text-muted-foreground text-xs">
                {t("activity:import.gmail.npsSearchHelp")}
              </p>
            </div>
            {shownMessage && <p className="text-destructive text-xs">{shownMessage}</p>}
            <DialogFooter className="gap-2 sm:gap-0">
              {settings?.hasPassword && (
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => setEditing(false)}
                  disabled={busy}
                >
                  {t("activity:import.toolbar.cancel")}
                </Button>
              )}
              <Button type="submit" disabled={busy || !email.trim()}>
                {saveMutation.isPending && <Icons.Spinner className="me-2 h-4 w-4 animate-spin" />}
                {t("activity:import.gmail.save")}
              </Button>
            </DialogFooter>
          </form>
        ) : (
          <form
            className="space-y-3"
            onSubmit={(e) => {
              e.preventDefault();
              setMessage(null);
              fetchMutation.mutate();
            }}
          >
            <div className="bg-muted/30 flex items-center justify-between gap-2 rounded-md p-2 text-xs">
              <span className="truncate">
                {t("activity:import.gmail.connectedAs", {
                  email: settings?.email ?? "",
                })}
              </span>
              <div className="flex shrink-0 gap-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={startEditing}
                  disabled={busy}
                >
                  {t("activity:import.gmail.change")}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => removeMutation.mutate()}
                  disabled={busy}
                >
                  {t("activity:import.gmail.remove")}
                </Button>
              </div>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="gmail-broker" className="text-xs">
                {t("activity:import.gmail.broker")}
              </Label>
              <Select
                value={effectiveBroker}
                items={Object.fromEntries(GMAIL_BROKERS.map((b) => [b.id, b.label]))}
                onValueChange={(value) => value && setBroker(value as GmailBroker)}
              >
                <SelectTrigger id="gmail-broker" className="h-9 text-sm">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {GMAIL_BROKERS.map((b) => (
                    <SelectItem key={b.id} value={b.id}>
                      {b.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="gmail-since" className="text-xs">
                {t("activity:import.gmail.since")}
              </Label>
              <Input
                id="gmail-since"
                type="date"
                value={since}
                onChange={(e) => setSince(e.target.value)}
                disabled={busy}
              />
              <p className="text-muted-foreground text-xs">
                {lastFetched
                  ? t("activity:import.gmail.sinceHelpLast", {
                      date: lastFetched,
                    })
                  : effectiveBroker === "nps"
                    ? t("activity:import.gmail.sinceHelpFirstNps")
                    : t("activity:import.gmail.sinceHelpFirst")}
              </p>
            </div>
            {shownMessage && <p className="text-muted-foreground text-xs">{shownMessage}</p>}
            <DialogFooter className="gap-2 sm:gap-0">
              <Button
                type="button"
                variant="outline"
                onClick={() => handleOpenChange(false)}
                disabled={busy}
              >
                {t("activity:import.toolbar.cancel")}
              </Button>
              <Button type="submit" disabled={busy}>
                {fetchMutation.isPending && <Icons.Spinner className="me-2 h-4 w-4 animate-spin" />}
                {t("activity:import.gmail.fetch")}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
