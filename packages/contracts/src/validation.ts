export type Severity = "violation" | "warning" | "info";

export interface ValidationResult {
  focus_node: string;
  path: string;
  value: unknown;
  source_shape: string;
  constraint: string;
  severity: Severity;
  message: string;
}

/** D1 report: violations block, warnings route Auto to Manual, info is informational. INV-30. */
export interface ValidationReport {
  conforms: boolean;
  shapes_revision: string;
  results: ValidationResult[];
}

export interface StructuralValidator {
  validate(input: unknown): ValidationReport;
}
