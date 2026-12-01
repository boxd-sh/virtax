export type FailureClass = "invalid" | "missing" | "conflict" | "exhausted" | "forbidden" | "unavailable";

export type Failure<Class extends FailureClass = FailureClass, Reason extends string = string> = {
  readonly failure: Class;
  readonly reason: Reason;
  readonly [detail: string]: unknown;
};

const classes: readonly string[] = ["invalid", "missing", "conflict", "exhausted", "forbidden", "unavailable"];

export function failed<T>(value: T): value is Extract<T, Failure> {
  return (
    typeof value === "object" &&
    value !== null &&
    "failure" in value &&
    "reason" in value &&
    typeof (value as { failure: unknown }).failure === "string" &&
    classes.includes((value as { failure: string }).failure)
  );
}

export function fail<Class extends FailureClass>(failure: Class, reason: string, details: Record<string, unknown> = {}): Failure<Class> {
  return { ...details, failure, reason };
}

export function details(of: Failure): [string, unknown][] {
  return Object.entries(of).filter(([name]) => name !== "failure" && name !== "reason");
}
