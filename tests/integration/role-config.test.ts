import { describe, expect, it } from "vitest";
import { validateRole, type RoleConfiguration } from "./role-config.js";

const runtime: RoleConfiguration = {
  rolname: "cboard_runtime",
  rolsuper: false,
  rolcreatedb: false,
  rolcreaterole: false,
  rolreplication: false,
  rolbypassrls: false,
  rolcanlogin: true,
  rolinherit: false,
  memberships: [],
};

describe("T8_preprovisioned_test_roles_fail_closed", () => {
  it("accepts least-privilege roles without changing them", () => {
    const snapshot = structuredClone(runtime);
    validateRole("cboard_runtime", runtime);
    validateRole("cboard_migrator", { ...runtime, rolname: "cboard_migrator", rolinherit: true });
    expect(runtime).toEqual(snapshot);
  });
  it("rejects missing roles rather than provisioning them", () => {
    expect(() => {
      validateRole("cboard_runtime", undefined);
    }).toThrow(/pre-provisioned/);
  });
  it.each([
    { rolsuper: true },
    { rolcreatedb: true },
    { rolcreaterole: true },
    { rolreplication: true },
    { rolbypassrls: true },
    { rolcanlogin: false },
    { rolinherit: true },
    { memberships: ["privileged_parent"] },
    { rolname: "postgres" },
  ])("rejects unsafe configuration %j without repair", (drift) => {
    const role = { ...runtime, ...drift };
    const snapshot = structuredClone(role);
    expect(() => {
      validateRole("cboard_runtime", role);
    }).toThrow(/unsafe/);
    expect(role).toEqual(snapshot);
  });
});
