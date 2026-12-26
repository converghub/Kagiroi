// For malformed-but-authentically-signed test fixtures only. This helper
// is never part of a Dawn bundle. Never serialize or return the test seed.
import { pqSign } from '../site/pqc.mjs';

export async function signFixture(pair, bytes) {
  const {version, build, publicKey, wrappingKey, nonce, sealed} = pair.privateKey;
  const aad = [version, 'Kagiroi.Dawn.CityLetter.v2', build, publicKey];
  const params = {name:'AES-GCM', iv:Buffer.from(nonce,'base64url'), tagLength:128,
    additionalData:Buffer.from(JSON.stringify(aad))};
  const seed = new Uint8Array(await crypto.subtle.decrypt(params, wrappingKey, Buffer.from(sealed,'base64url')));
  try { return await pqSign(seed, bytes); }
  finally { seed.fill(0); }
}
