export interface RoleConfiguration {
  rolname: string;
  rolsuper: boolean;
  rolcreatedb: boolean;
  rolcreaterole: boolean;
  rolreplication: boolean;
  rolbypassrls: boolean;
  rolcanlogin: boolean;
  rolinherit: boolean;
  memberships: string[];
}

/** Fail closed on shared-cluster role drift; validation never repairs it. */
export function validateRole(name: string, role: RoleConfiguration | undefined): void {
  if (!role) throw new Error(`${name} must be pre-provisioned; test setup does not create roles`);
  if (
    role.rolname !== name ||
    !role.rolcanlogin ||
    role.rolsuper ||
    role.rolcreatedb ||
    role.rolcreaterole ||
    role.rolreplication ||
    role.rolbypassrls ||
    (name === "cboard_runtime" && role.rolinherit) ||
    role.memberships.length !== 0
  ) {
    throw new Error(
      `${name} configuration is unsafe; provision least-privilege roles outside normal tests`,
    );
  }
}
