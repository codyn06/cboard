import { isIP } from "node:net";

/**
 * Address classification for outbound fetches (SRC ingestion, INV-22: fetched content is data
 * and the fetch must not become a way to reach internal services). Only globally routable
 * unicast addresses pass. Identity normalization is not part of this decision.
 */

function v4Octets(address: string): number[] | null {
  const parts = address.split(".");
  if (parts.length !== 4) return null;
  // A leading zero is read as octal by some stacks and decimal by others: refuse the form.
  const octets = parts.map((p) => (/^(0|[1-9][0-9]{0,2})$/.test(p) ? Number(p) : NaN));
  return octets.every((n) => n >= 0 && n <= 255) ? octets : null;
}

/** [prefix octets..., bits] for IPv4 ranges that are not globally routable unicast. */
const V4_BLOCKED: readonly (readonly [number, number, number, number, number])[] = [
  [0, 0, 0, 0, 8],
  [10, 0, 0, 0, 8],
  [100, 64, 0, 0, 10],
  [127, 0, 0, 0, 8],
  [169, 254, 0, 0, 16],
  [172, 16, 0, 0, 12],
  [192, 0, 0, 0, 24],
  [192, 0, 2, 0, 24],
  [192, 31, 196, 0, 24],
  [192, 52, 193, 0, 24],
  [192, 88, 99, 0, 24],
  [192, 175, 48, 0, 24],
  [192, 168, 0, 0, 16],
  [198, 18, 0, 0, 15],
  [198, 51, 100, 0, 24],
  [203, 0, 113, 0, 24],
  [224, 0, 0, 0, 4],
  [240, 0, 0, 0, 4],
];

function inV4(octets: number[], range: readonly [number, number, number, number, number]): boolean {
  const toInt = (o: readonly number[]): number =>
    ((o[0] ?? 0) * 2 ** 24 + (o[1] ?? 0) * 2 ** 16 + (o[2] ?? 0) * 2 ** 8 + (o[3] ?? 0)) >>> 0;
  const bits = range[4];
  const mask = bits === 0 ? 0 : (0xffffffff << (32 - bits)) >>> 0;
  return (toInt(octets) & mask) >>> 0 === (toInt(range) & mask) >>> 0;
}

function blockedV4(address: string): boolean {
  const octets = v4Octets(address);
  return octets === null || V4_BLOCKED.some((range) => inV4(octets, range));
}

/** Eight 16-bit groups of an IPv6 address, or null when it is not valid. */
function v6Groups(address: string): number[] | null {
  let text = address.toLowerCase();
  const tail = /(\d+\.\d+\.\d+\.\d+)$/.exec(text);
  if (tail) {
    const o = v4Octets(tail[1] ?? "");
    if (o === null) return null;
    text =
      text.slice(0, text.length - (tail[1] ?? "").length) +
      `${((o[0] ?? 0) * 256 + (o[1] ?? 0)).toString(16)}:${((o[2] ?? 0) * 256 + (o[3] ?? 0)).toString(16)}`;
  }
  const halves = text.split("::");
  if (halves.length > 2) return null;
  const parse = (s: string): number[] | null => {
    if (s === "") return [];
    const out: number[] = [];
    for (const g of s.split(":")) {
      if (!/^[0-9a-f]{1,4}$/.test(g)) return null;
      out.push(parseInt(g, 16));
    }
    return out;
  };
  const head = parse(halves[0] ?? "");
  const rest = halves.length === 2 ? parse(halves[1] ?? "") : [];
  if (head === null || rest === null) return null;
  if (halves.length === 1) return head.length === 8 ? head : null;
  const fill = 8 - head.length - rest.length;
  if (fill < 1) return null;
  return [...head, ...new Array<number>(fill).fill(0), ...rest];
}

function embeddedV4(hi: number, lo: number): string {
  return `${String(hi >> 8)}.${String(hi & 255)}.${String(lo >> 8)}.${String(lo & 255)}`;
}

function blockedV6(address: string): boolean {
  const g = v6Groups(address);
  if (g === null) return true;
  const [a = 0, b = 0, c = 0, d = 0, e = 0, f = 0, x = 0, y = 0] = g;
  if (g.every((n) => n === 0)) return true; // ::
  if (g.slice(0, 7).every((n) => n === 0) && y === 1) return true; // ::1
  // ::/96 (deprecated IPv4-compatible), ::ffff:0:0/96 (IPv4-mapped) and ::ffff:0:0:0/96
  // (IPv4-translated) are never a destination a resolver should return: a mapped address is
  // how a v4 target is smuggled past a v6 check, so none of them is allowed.
  if (a === 0 && b === 0 && c === 0 && d === 0 && e === 0 && (f === 0xffff || f === 0)) return true;
  if (a === 0 && b === 0 && c === 0 && d === 0 && e === 0xffff && f === 0) return true;
  if (a === 0x64 && b === 0xff9b && c === 0 && d === 0 && e === 0 && f === 0) {
    return blockedV4(embeddedV4(x, y)); // NAT64
  }
  if (a === 0x2002) return blockedV4(embeddedV4(b, c)); // 6to4
  if (a === 0x0100 && b === 0 && c === 0 && d === 0) return true; // discard 100::/64
  if (a === 0x2001 && (b === 0xdb8 || b <= 0x1ff)) return true; // 2001::/23 (Teredo, ORCHID...), 2001:db8::/32
  if (a === 0x3fff && (b & 0xf000) === 0) return true; // documentation 3fff::/20
  if (a === 0x2620 && b === 0x4f && c === 0x8000) return true; // AS112 direct delegation
  if ((a & 0xfe00) === 0xfc00) return true; // unique local fc00::/7
  if ((a & 0xffc0) === 0xfe80) return true; // link-local fe80::/10
  if ((a & 0xffc0) === 0xfec0) return true; // deprecated site-local
  if ((a & 0xff00) === 0xff00) return true; // multicast
  return (a & 0xe000) !== 0x2000; // outside global unicast 2000::/3
}

/** True when `address` is NOT a globally routable unicast address (or is not an IP at all). */
export function isBlockedAddress(address: string): boolean {
  // A scope id selects an interface, so a zoned address is local by construction.
  if (address.includes("%")) return true;
  const family = isIP(address);
  if (family === 4) return blockedV4(address);
  if (family === 6) return blockedV6(address);
  return true;
}

const BLOCKED_NAME_SUFFIXES = [".localhost", ".local", ".internal", ".localdomain", ".home.arpa"];
const BLOCKED_NAMES = new Set(["localhost", "metadata", "metadata.google.internal"]);

/** Hostnames refused before any lookup (resolution is still checked afterwards). */
export function isBlockedHostname(hostname: string): boolean {
  const name = hostname.toLowerCase().replace(/\.$/, "");
  return BLOCKED_NAMES.has(name) || BLOCKED_NAME_SUFFIXES.some((s) => name.endsWith(s));
}
