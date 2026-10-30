import { isBlockedAddress, isBlockedHostname } from "@cboard/ingest";
import { describe, expect, it } from "vitest";

describe("SRC_ingest_address_blocking", () => {
  it.each([
    "127.0.0.1",
    "127.255.255.254",
    "0.0.0.0",
    "10.1.2.3",
    "172.16.0.1",
    "172.31.255.255",
    "192.168.1.1",
    "169.254.169.254",
    "100.64.0.1",
    "198.18.0.1",
    "224.0.0.1",
    "255.255.255.255",
    "::",
    "::1",
    "::ffff:127.0.0.1",
    "::ffff:7f00:1",
    "::ffff:169.254.169.254",
    "::ffff:8.8.8.8",
    "::ffff:0:8.8.8.8",
    "::8.8.8.8",
    "::127.0.0.1",
    "64:ff9b::7f00:1",
    "64:ff9b::a00:1",
    "64:ff9b:1::1",
    "2002:7f00:1::",
    "2002:a9fe:a9fe::1",
    "2001::1",
    "2001:0:4136:e378:8000:63bf:3fff:fdd2",
    "2001:2::1",
    "2001:10::1",
    "2001:20::1",
    "3fff::1",
    "5f00::1",
    "100::1",
    "2620:4f:8000::1",
    "fec0::1",
    "2606:4700:4700::1111%eth0",
    "192.0.0.8",
    "192.0.0.170",
    "192.0.2.1",
    "192.31.196.1",
    "192.52.193.1",
    "192.88.99.1",
    "192.175.48.1",
    "198.51.100.1",
    "203.0.113.1",
    "240.0.0.1",
    "010.0.0.1",
    "127.1",
    "0x7f.0.0.1",
    "2130706433",
    "1.2.3",
    "fc00::1",
    "fd12:3456::1",
    "fe80::1",
    "fe80::1%eth0",
    "ff02::1",
    "2001:db8::1",
    "not-an-ip",
    "",
  ])("blocks %s", (address) => {
    expect(isBlockedAddress(address)).toBe(true);
  });

  it.each([
    "8.8.8.8",
    "93.184.216.34",
    "172.32.0.1",
    "172.15.255.255",
    "2606:4700:4700::1111",
    "2a00:1450:4001:81b::200e",
    "2001:4860:4860::8888",
  ])("allows globally routable %s", (address) => {
    expect(isBlockedAddress(address)).toBe(false);
  });

  it("blocks local and metadata host names", () => {
    for (const name of [
      "localhost",
      "LOCALHOST.",
      "a.localhost",
      "metadata.google.internal",
      "printer.local",
    ]) {
      expect(isBlockedHostname(name)).toBe(true);
    }
    expect(isBlockedHostname("example.com")).toBe(false);
  });
});
