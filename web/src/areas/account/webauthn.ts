import { MOCK_API } from "@/mocks/browser";
import type { Assertion, FactorMethods, KeyOptions } from "./ui-api";

// The browser's half of a security key (WebAuthn): ES256 only, as the edge accepts
// (`crates/identity/src/webauthn.rs`). Binary fields travel as base64url. The mock has no
// authenticator, so it answers fixed bytes the mock handlers accept.

const b64url = (b: ArrayBuffer) =>
  btoa(String.fromCharCode(...new Uint8Array(b)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
const unb64url = (s: string) =>
  Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));

export const webauthnAvailable = () =>
  MOCK_API || (typeof window !== "undefined" && "PublicKeyCredential" in window);

/** Signs `methods.webauthn`'s challenge with one of the account's keys. */
export async function assertKey(w: NonNullable<FactorMethods["webauthn"]>): Promise<Assertion> {
  if (MOCK_API) {
    return {
      credential: w.credentials[0] ?? "",
      authenticator_data: "",
      client_data: "",
      signature: "",
    };
  }
  const c = (await navigator.credentials.get({
    publicKey: {
      challenge: unb64url(w.challenge),
      allowCredentials: w.credentials.map((id) => ({ type: "public-key", id: unb64url(id) })),
      userVerification: "discouraged",
      timeout: 60_000,
    },
  })) as PublicKeyCredential | null;
  if (!c) throw new Error("No security key answered.");
  const r = c.response as AuthenticatorAssertionResponse;
  return {
    credential: b64url(c.rawId),
    authenticator_data: b64url(r.authenticatorData),
    client_data: b64url(r.clientDataJSON),
    signature: b64url(r.signature),
  };
}

/** Registers a new key for `o`: the attestation the edge checks and stores. */
export async function createKey(
  o: KeyOptions,
): Promise<{ attestation_object: string; client_data: string }> {
  if (MOCK_API) return { attestation_object: "", client_data: "" };
  const c = (await navigator.credentials.create({
    publicKey: {
      challenge: unb64url(o.challenge),
      rp: o.rp,
      user: { id: unb64url(o.user.id), name: o.user.name, displayName: o.user.name },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      excludeCredentials: o.exclude.map((id) => ({ type: "public-key", id: unb64url(id) })),
      attestation: "none",
      authenticatorSelection: { userVerification: "discouraged" },
      timeout: 60_000,
    },
  })) as PublicKeyCredential | null;
  if (!c) throw new Error("No security key answered.");
  const r = c.response as AuthenticatorAttestationResponse;
  return { attestation_object: b64url(r.attestationObject), client_data: b64url(r.clientDataJSON) };
}
