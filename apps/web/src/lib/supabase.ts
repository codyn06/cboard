import type { SupabaseClient } from "@supabase/supabase-js";
import type { AuthConfig } from "./http.js";

/**
 * Supabase Auth in the browser (#29). Supabase only proves who the person is; the cboard server
 * then exchanges the access token for its own session cookie (invite-only) and the browser keeps
 * no Supabase session afterwards. The library loads on demand, so guests never download it.
 */
let client: Promise<SupabaseClient> | null = null;

export function supabase(config: AuthConfig): Promise<SupabaseClient> {
  client ??= import("@supabase/supabase-js").then(({ createClient }) =>
    createClient(config.supabase_url, config.publishable_key, {
      auth: {
        flowType: "pkce",
        detectSessionInUrl: false,
        autoRefreshToken: false,
        persistSession: true,
      },
    }),
  );
  return client;
}

export const CALLBACK_PATH = "/auth/callback";
export const callbackUrl = () => `${window.location.origin}${CALLBACK_PATH}`;

export type Provider = "github" | "google";

export async function signInWithProvider(config: AuthConfig, provider: Provider): Promise<void> {
  const sb = await supabase(config);
  const { error } = await sb.auth.signInWithOAuth({
    provider,
    options: { redirectTo: callbackUrl() },
  });
  if (error) throw new Error(error.message);
}

/** Returns the access token to exchange. */
export async function signInWithPassword(
  config: AuthConfig,
  email: string,
  password: string,
): Promise<string> {
  const sb = await supabase(config);
  const { data, error } = await sb.auth.signInWithPassword({ email, password });
  if (error) throw new Error(error.message);
  return data.session.access_token;
}

/** Sends a sign-in link; never creates a Supabase account (invite-only). */
export async function sendMagicLink(config: AuthConfig, email: string): Promise<void> {
  const sb = await supabase(config);
  const { error } = await sb.auth.signInWithOtp({
    email,
    options: { shouldCreateUser: false, emailRedirectTo: callbackUrl() },
  });
  if (error) throw new Error(error.message);
}

/**
 * Finishes a redirect sign-in on /auth/callback: a PKCE `code` (OAuth, magic link) or the
 * `#access_token` fragment of an invitation link. Returns the access token, or throws with the
 * provider's error description.
 */
export async function completeRedirect(config: AuthConfig, href: string): Promise<string> {
  const url = new URL(href);
  const fragment = new URLSearchParams(url.hash.slice(1));
  const problem =
    url.searchParams.get("error_description") ?? fragment.get("error_description") ?? null;
  if (problem) throw new Error(problem);
  const sb = await supabase(config);
  const code = url.searchParams.get("code");
  if (code) {
    const { data, error } = await sb.auth.exchangeCodeForSession(code);
    if (error) throw new Error(error.message);
    return data.session.access_token;
  }
  const token = fragment.get("access_token");
  if (token) return token;
  throw new Error("This sign-in link is incomplete or has already been used.");
}

/** Drops the browser's Supabase session; the cboard cookie is the only session kept. */
export async function forgetSupabaseSession(config: AuthConfig): Promise<void> {
  const sb = await supabase(config);
  await sb.auth.signOut({ scope: "local" }).catch(() => undefined);
}
