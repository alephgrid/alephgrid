// The browser's receipt checks against the vector the Rust code makes
// (governance::verify::tests::the_browser_test_vector_matches_the_rust_code).
// Run: node --experimental-strip-types web/src/verify/check.test.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { bytes, leafHash, parseNote, parseVerifierKey, rootFromInclusion, same, verifyConsistency, verifyCosigned, verifySigned } from "./check.ts";

const v = JSON.parse(readFileSync(new URL("./vector.json", import.meta.url), "utf8"));
const proof = v.inclusion.map(bytes);
const root = bytes(v.root);

const got = await rootFromInclusion(await leafHash(v.leaf), v.index, v.size, proof);
assert.ok(got && same(got, root), "the inclusion proof leads to the root");
const wrong = await rootFromInclusion(await leafHash(v.leaf + " "), v.index, v.size, proof);
assert.ok(!same(wrong, root), "another entry does not");
assert.equal(await rootFromInclusion(await leafHash(v.leaf), v.index, v.size, proof.slice(1)), null, "a short proof is refused");

assert.ok(await verifyConsistency(v.old_size, v.size, bytes(v.old_root), root, v.consistency.map(bytes)), "the old tree is a prefix");
assert.ok(!(await verifyConsistency(v.old_size, v.size, root, root, v.consistency.map(bytes))), "another old root is not");

const note = parseNote(v.note);
assert.ok(note && note.size === v.size && note.root === v.root);
const logKey = parseVerifierKey(v.log_key);
assert.ok(await verifySigned(note, logKey), "the checkpoint is signed with the log key");
const tampered = parseNote(v.note.replace(`\n${v.size}\n`, `\n${v.size + 1}\n`));
assert.ok(!(await verifySigned(tampered, logKey)), "a changed checkpoint is not");
assert.equal(await verifyCosigned(note, parseVerifierKey(v.witness_key)), v.cosigned_at, "the witness cosigned it");
assert.equal(await verifyCosigned(tampered, parseVerifierKey(v.witness_key)), null);

console.log("receipt checks: all passed");
