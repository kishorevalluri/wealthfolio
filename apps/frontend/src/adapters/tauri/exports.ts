import type { ExportDataType, ExportedFileFormat } from "@/lib/types";
import type { DataExportResult } from "../types";
import { invoke } from "./core";
import { saveAppDataFileViaPicker } from "./files";

interface BackendDataExportResult {
  status: "saved" | "pending" | "empty" | "canceled";
  relativePath?: string;
  filename?: string;
}

export const exportDataFile = async (
  format: ExportedFileFormat,
  data: ExportDataType,
): Promise<DataExportResult> => {
  const result = await invoke<BackendDataExportResult>("export_data_file", {
    dataType: data,
    format,
  });

  if (result.status === "pending") {
    if (!result.relativePath || !result.filename) {
      throw new Error("Export did not return a pending file path");
    }

    const saved = await saveAppDataFileViaPicker(result.relativePath, result.filename);
    return saved ? { status: "saved", filename: result.filename } : { status: "canceled" };
  }

  return {
    status: result.status,
    filename: result.filename,
  };
};

export const exportIndianScheduleCg = async (
  filter?: unknown,
  financialYear?: number,
): Promise<DataExportResult> => {
  const result = await invoke<BackendDataExportResult>("export_indian_schedule_cg", {
    filter,
    financialYear,
  });

  if (result.status === "pending") {
    if (!result.relativePath || !result.filename) {
      throw new Error("Export did not return a pending file path");
    }

    const saved = await saveAppDataFileViaPicker(result.relativePath, result.filename);
    return saved ? { status: "saved", filename: result.filename } : { status: "canceled" };
  }

  return {
    status: result.status,
    filename: result.filename,
  };
};

/** Saves one part (0-based) of the ClearTax capital gains workbook. */
export const exportIndianClearTax = async (
  filter?: unknown,
  financialYear?: number,
  part = 0,
): Promise<DataExportResult> => {
  const result = await invoke<BackendDataExportResult>("export_indian_cleartax", {
    filter,
    financialYear,
    part,
  });

  if (result.status === "pending") {
    if (!result.relativePath || !result.filename) {
      throw new Error("Export did not return a pending file path");
    }
    const saved = await saveAppDataFileViaPicker(result.relativePath, result.filename);
    return saved ? { status: "saved", filename: result.filename } : { status: "canceled" };
  }

  return { status: result.status, filename: result.filename };
};

/** Saves the portfolio and tax report workbook of a financial year. */
export const exportIndianReport = async (
  filter?: unknown,
  financialYear?: number,
): Promise<DataExportResult> => {
  const result = await invoke<BackendDataExportResult>("export_indian_report", {
    filter,
    financialYear,
  });

  if (result.status === "pending") {
    if (!result.relativePath || !result.filename) {
      throw new Error("Export did not return a pending file path");
    }
    const saved = await saveAppDataFileViaPicker(result.relativePath, result.filename);
    return saved ? { status: "saved", filename: result.filename } : { status: "canceled" };
  }

  return { status: result.status, filename: result.filename };
};
