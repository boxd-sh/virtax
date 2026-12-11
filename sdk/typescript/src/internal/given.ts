import protobuf from "protobufjs";

const widths: Record<string, readonly [least: number, beyond: number]> = {
  uint32: [0, 2 ** 32],
  fixed32: [0, 2 ** 32],
  int32: [-(2 ** 31), 2 ** 31],
  sint32: [-(2 ** 31), 2 ** 31],
  sfixed32: [-(2 ** 31), 2 ** 31],
  uint64: [0, 2 ** 64],
  fixed64: [0, 2 ** 64],
  int64: [-(2 ** 63), 2 ** 63],
  sint64: [-(2 ** 63), 2 ** 63],
  sfixed64: [-(2 ** 63), 2 ** 63],
};

const largest: Record<string, string> = {
  uint32: "4294967295",
  fixed32: "4294967295",
  int32: "2147483647",
  sint32: "2147483647",
  sfixed32: "2147483647",
  uint64: "18446744073709551615",
  fixed64: "18446744073709551615",
  int64: "9223372036854775807",
  sint64: "9223372036854775807",
  sfixed64: "9223372036854775807",
};

const neverBelowNothing = new Set(["held_still_at_most"]);

function separated(digits: string): string {
  const start = digits.startsWith("-") ? 1 : 0;
  let out = "";
  let at = digits.length;
  for (; at >= start + 4; at -= 3) out = `_${digits.slice(at - 3, at)}${out}`;
  return `${digits.slice(0, at)}${out}`;
}

/** A value as Node writes it after "Received" when it refuses an argument. */
function received(value: unknown, kind: "type" | "range"): string {
  if (value === null || value === undefined) return String(value);
  if (typeof value === "bigint") {
    const written = value > 2n ** 32n || value < -(2n ** 32n) ? separated(String(value)) : String(value);
    return kind === "type" ? `type bigint (${written}n)` : `${written}n`;
  }
  if (typeof value === "number") {
    const written = Number.isInteger(value) && Math.abs(value) > 2 ** 32 ? separated(String(value)) : String(value);
    return kind === "type" ? `type number (${written})` : written;
  }
  if (typeof value === "string") return `type string ('${value.length > 28 ? `${value.slice(0, 25)}...` : value}')`;
  if (typeof value === "function") return `function ${value.name}`;
  if (typeof value === "object") return value.constructor?.name ? `an instance of ${value.constructor.name}` : "an object";
  return `type ${typeof value} (${String(value)})`;
}

function refused(kind: "type" | "range", field: string, value: unknown, must: string): Error {
  const error =
    kind === "type"
      ? new TypeError(`The "${field}" argument must be of type number. Received ${received(value, "type")}`)
      : new RangeError(`The value of "${field}" is out of range. It must be ${must}. Received ${received(value, "range")}`);
  return Object.assign(error, { code: kind === "type" ? "ERR_INVALID_ARG_TYPE" : "ERR_OUT_OF_RANGE" });
}

/** The refusal of a number that must be given and is not one, as Node refuses an argument. */
export function notANumber(field: string, value: unknown): Error {
  return refused("type", field, value, "");
}

function number(field: string, name: string, type: string, value: unknown): void {
  const width = widths[type];
  if (width === undefined) return;
  if (typeof value !== "number") throw refused("type", field, value, "");
  if (!Number.isInteger(value)) throw refused("range", field, value, "an integer");
  const [least, beyond] = neverBelowNothing.has(name) ? [0, width[1]] : width;
  if (value < least || value >= beyond) throw refused("range", field, value, `>= ${least} && <= ${largest[type]}`);
}

function walk(type: protobuf.Type, message: Record<string, unknown>, path: string): void {
  for (const field of type.fieldsArray) {
    const value = message[field.name];
    if (value === undefined || value === null) continue;
    const named = path === "" ? field.name : `${path}.${field.name}`;
    const each = (one: unknown, at: string) => {
      if (field.resolvedType instanceof protobuf.Type) {
        if (typeof one === "object" && one !== null && !(one instanceof Uint8Array)) walk(field.resolvedType, one as Record<string, unknown>, at);
      } else if (!(field.resolvedType instanceof protobuf.Enum)) {
        number(at, field.name, field.type, one);
      }
    };
    if (field.map && typeof value === "object") for (const [key, one] of Object.entries(value)) each(one, `${named}[${JSON.stringify(key)}]`);
    else if (field.repeated && Array.isArray(value)) value.forEach((one, at) => each(one, `${named}[${at}]`));
    else each(value, named);
  }
}

/** Refuses, before anything is sent, a request with a number its field cannot carry as it was given. */
export function asGiven(root: protobuf.Root, path: string, request: object): void {
  const [service, name] = path.slice(1).split("/") as [string, string];
  const type = root.lookupService(service).methods[name]?.resolvedRequestType;
  if (type) walk(type, request as Record<string, unknown>, "");
}
