// Passkeys (backlog EA.11): register one, and sign changeset decisions with it. Once you have
// a passkey, every decision you make carries your passkey's signature over the exact change.

import { http } from "./api";

const b64 = (b: ArrayBuffer): string => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const unb64 = (s: string): Uint8Array<ArrayBuffer> => {
  const bin = atob(s.replace(/-/g, "+").replace(/_/g, "/"));
  const out = new Uint8Array(new ArrayBuffer(bin.length));
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
};

export type PasskeyAssertion = { credential_id: string; authenticator_data: string; client_data_json: string; signature: string };

/** Register a passkey on this device. */
export async function registerPasskey(label: string): Promise<void> {
  const start = await http<{ challenge: string; rp_id: string; user_id: string; user_name: string }>("POST", "/api/passkeys/register/start");
  const cred = await navigator.credentials.create({ publicKey: {
    challenge: unb64(start.challenge), rp: { id: start.rp_id, name: "Alephgrid" },
    user: { id: unb64(start.user_id), name: start.user_name, displayName: start.user_name },
    pubKeyCredParams: [{ type: "public-key", alg: -7 }, { type: "public-key", alg: -8 }],
    authenticatorSelection: { userVerification: "required", residentKey: "preferred" }, attestation: "none",
  } }) as PublicKeyCredential | null;
  if (!cred) throw new Error("no passkey was made");
  const r = cred.response as AuthenticatorAttestationResponse;
  const pk = r.getPublicKey();
  if (!pk) throw new Error("this browser does not expose the passkey's public key");
  await http("POST", "/api/passkeys/register/finish", {
    challenge: start.challenge, credential_id: b64(cred.rawId), public_key: b64(pk), alg: r.getPublicKeyAlgorithm(),
    authenticator_data: b64(r.getAuthenticatorData()), client_data_json: b64(r.clientDataJSON), label,
  });
}

/** Sign a decision on a changeset with one of your passkeys. */
export async function signDecision(workbook: string, changeset: string, approve: boolean): Promise<PasskeyAssertion> {
  const c = await http<{ challenge: string; credential_ids: string[] }>("POST", "/api/passkeys/decision-challenge", { workbook, changeset, approve });
  const cred = await navigator.credentials.get({ publicKey: {
    challenge: unb64(c.challenge), userVerification: "required",
    allowCredentials: c.credential_ids.map((id) => ({ type: "public-key" as const, id: unb64(id) })),
  } }) as PublicKeyCredential | null;
  if (!cred) throw new Error("the passkey was not used");
  const r = cred.response as AuthenticatorAssertionResponse;
  return { credential_id: b64(cred.rawId), authenticator_data: b64(r.authenticatorData), client_data_json: b64(r.clientDataJSON), signature: b64(r.signature) };
}

/** Sign one approval of several changesets (the list and their effect digests) with a passkey. */
export async function signBatch(items: { workbook: string; changeset: string }[]): Promise<PasskeyAssertion> {
  const c = await http<{ challenge: string; credential_ids: string[] }>("POST", "/api/passkeys/batch-challenge", { items });
  const cred = await navigator.credentials.get({ publicKey: {
    challenge: unb64(c.challenge), userVerification: "required",
    allowCredentials: c.credential_ids.map((id) => ({ type: "public-key" as const, id: unb64(id) })),
  } }) as PublicKeyCredential | null;
  if (!cred) throw new Error("the passkey was not used");
  const r = cred.response as AuthenticatorAssertionResponse;
  return { credential_id: b64(cred.rawId), authenticator_data: b64(r.authenticatorData), client_data_json: b64(r.clientDataJSON), signature: b64(r.signature) };
}

/** Whether an error asks for a passkey signature. */
export function needsPasskey(e: unknown): boolean {
  return e instanceof Error && e.message.includes("confirm with your passkey");
}
