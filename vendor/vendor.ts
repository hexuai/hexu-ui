// Rebuilds the vendored egui renderers from the pinned crates and local.patch, or checks that the
// committed files match them.
//
// usage: bun native/hexu-ui/vendor/vendor.ts [--check]
//
// tar and patch run as subprocesses: no in-process API unpacks a crate or applies a unified diff.
import { $ } from "bun";
import { mkdtemp, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";

const HERE = import.meta.dir;
/** Crate, version, SHA-256 of the archive on crates.io (the checksum Cargo.lock had for it). */
const CRATES = [
  ["eframe", "0.38.1", "a824764eaf4d7d9752c4642a54c105f0cbe35068823520b0120604b1b15f03fe"],
  ["egui", "0.38.1", "45edb9465240e7d8b3837bacfeb690bce8bf9d8a63a02de7e6c1f8ae7285db26"],
  ["epaint", "0.38.1", "7e3c896059bf64a121101c8f6c2f45d067f95a8856e197f31a1b362c3e7380ba"],
  ["egui-wgpu", "0.38.1", "e82e660b4546ed85f3130a3aed566861d59fa3b01ed2dc61c42b63224c64088e"],
  ["egui_glow", "0.38.1", "2a0b25f3049f3c6a8dd5b5ed60276e3e8d2f0b36835bdecd5d68c1ed0fa245e7"],
  ["wgpu-core", "30.0.2", "ad661da2ee99f208c30090b585284b2ab5b8bf2358ddf2d2215592808ec62f1a"],
  ["sctk-adwaita", "0.10.1", "b6277f0217056f77f1d8f49f2950ac6c278c0d607c45f5ee99328d792ede24ec"],
] as const;
/** What Cargo adds to an archive and a path dependency does not use. */
const LEFT_OUT = ["Cargo.lock", "Cargo.toml.orig", ".cargo_vcs_info.json"];

const work = await mkdtemp(join(homedir(), ".cache/hexu-ui-vendor-"));
try {
  for (const [name, version, sha256] of CRATES) {
    const url = `https://static.crates.io/crates/${name}/${name}-${version}.crate`;
    const response = await fetch(url);
    if (!response.ok) throw new Error(`${url}: ${response.status}`);
    const archive = await response.bytes();
    const found = new Bun.CryptoHasher("sha256").update(archive).digest("hex");
    if (found !== sha256) throw new Error(`${name} ${version} has SHA-256 ${found}`);
    const file = join(work, "archive");
    await Bun.write(file, archive);
    await $`mkdir ${join(work, name)}`;
    await $`tar -xzf ${file} -C ${join(work, name)} --strip-components=1`;
    await $`rm ${file}`;
    await $`rm -f ${LEFT_OUT.map((left) => join(work, name, left))}`;
    // Cargo hides the warnings of crates from the registry, and shows those of a path dependency.
    const manifest = join(work, name, "Cargo.toml");
    const [settings] = (await Bun.file(manifest).text()).split(/^\[lints\./m);
    await Bun.write(manifest, `${settings}[lints.rust]\nwarnings = "allow"\n`);
  }
  await $`patch --quiet --no-backup-if-mismatch -p1 -d ${work} -i ${join(HERE, "local.patch")}`;
  for (const [name] of CRATES) {
    if (process.argv.includes("--check")) {
      await $`diff -r ${join(work, name)} ${join(HERE, name)}`;
    } else {
      await $`rm -rf ${join(HERE, name)}`;
      await $`cp -r ${join(work, name)} ${join(HERE, name)}`;
    }
    console.log(`${name} ${process.argv.includes("--check") ? "matches" : "written"}`);
  }
} finally {
  await rm(work, { recursive: true });
}
