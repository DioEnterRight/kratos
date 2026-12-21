// Writes vectors.json: fixed inputs and the outputs every KRATOS Link implementation must reproduce.
import { createECDH, createHash, createHmac, createCipheriv, hkdfSync } from "node:crypto";
import { writeFileSync } from "node:fs";
const seq = (start, len) => Buffer.from(Array.from({ length: len }, (_, i) => (start + i) & 255));
const u = (b) => Buffer.from(b).toString("base64url");
function vector(mode, id, seed) {
  const phone = createECDH("prime256v1"), pc = createECDH("prime256v1");
  phone.setPrivateKey(seq(seed, 32)); pc.setPrivateKey(seq(seed + 64, 32));
  const psk = seq(seed + 128, 32), nPhone = seq(seed + 7, 16), nPc = seq(seed + 99, 16);
  const ss = phone.computeSecret(pc.getPublicKey());
  const z = Buffer.from([0]);
  const th = createHash("sha256").update(Buffer.concat([Buffer.from("kratos-link-v1"), z, Buffer.from(mode), z, Buffer.from(id), z,
    phone.getPublicKey(), nPhone, pc.getPublicKey(), nPc])).digest();
  const okm = Buffer.from(hkdfSync("sha256", ss, psk, Buffer.concat([Buffer.from("kratos-link-v1 keys"), th]), 128));
  const [kp, kc, mc, mp] = [0, 32, 64, 96].map((o) => okm.subarray(o, o + 32));
  const seal = (key, counter, text) => {
    const nonce = Buffer.alloc(12); nonce.writeBigUInt64BE(BigInt(counter), 4);
    const c = createCipheriv("aes-256-gcm", key, nonce);
    return u(Buffer.concat([c.update(text, "utf8"), c.final(), c.getAuthTag()]));
  };
  const msgs = ['{"t":"ping"}', '{"t":"ask","id":1,"text":"kholo Chrome \u2713"}'];
  return { mode, id, psk: u(psk), phone_private: u(phone.getPrivateKey()), phone_epk: u(phone.getPublicKey()), phone_nonce: u(nPhone),
    pc_private: u(pc.getPrivateKey()), pc_epk: u(pc.getPublicKey()), pc_nonce: u(nPc), shared_secret: u(ss), transcript_hash: u(th),
    key_phone_to_pc: u(kp), key_pc_to_phone: u(kc), pc_mac: u(createHmac("sha256", mc).update(th).digest()),
    phone_mac: u(createHmac("sha256", mp).update(th).digest()),
    phone_to_pc: msgs.map((plain, counter) => ({ counter, plain, frame: seal(kp, counter, plain) })),
    pc_to_phone: msgs.map((plain, counter) => ({ counter, plain, frame: seal(kc, counter, plain) })) };
}
const out = { version: 1, handshakes: [vector("pair", "p-0123456789abcdef", 1), vector("device", "d-fedcba9876543210", 33)],
  pairing_link: { link: `kratos://pair?v=1&i=p-0123456789abcdef&k=${u(seq(129, 32))}&p=47815&h=192.168.1.20,my-pc.local&n=My%20PC`,
    id: "p-0123456789abcdef", key: u(seq(129, 32)), port: 47815, hosts: ["192.168.1.20", "my-pc.local"], name: "My PC" } };
writeFileSync(new URL("vectors.json", import.meta.url), JSON.stringify(out, null, 2) + "\n");
