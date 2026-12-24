# Vendored libraries and fonts

The inbox's page runs on these files, served as they are from the binary
under `/static/vendor/`. Each is taken unmodified from its package's npm
tarball, after checking the tarball against the registry's `integrity`.
A test (`commands::serve::page::tests`) checks each file against the
SHA-256 below, so a file that changes fails the build until this table and
the test change with it. Each library's licence is beside it.

| File | Package | Path in the tarball | SHA-256 |
| --- | --- | --- | --- |
| `preact.module.js` | preact 10.29.8, MIT | `package/dist/preact.module.js` | `c30e721ebfdc6e2ad4c18c14d2dfb82667829c8aec27de1207774e3fc16858a8` |
| `hooks.module.js` | preact 10.29.8, MIT | `package/hooks/dist/hooks.module.js` | `a6ee626f2d01570592dd569a792e3f050154aa02890eead8c223fa3ed5aa3d5a` |
| `htm.module.js` | htm 3.1.1, Apache-2.0 | `package/dist/htm.module.js` | `ab33dd3f38059b9be4d5f5350128eefb2356639c4e0bbe9d9e8b3ba75847e9e4` |
| `marked.esm.js` | marked 18.0.14, MIT | `package/lib/marked.esm.js` | `528a1b88bef88fc27277e06036ce7f4afb6a220b18110ba57c09e292b24a7ce0` |
| `inter-latin-wght-normal.woff2` | @fontsource-variable/inter 5.3.0, OFL-1.1 | `package/files/inter-latin-wght-normal.woff2` | `3100e775e8616cd2611beecfa23a4263d7037586789b43f035236a2e6fbd4c62` |
| `jetbrains-mono-latin-wght-normal.woff2` | @fontsource-variable/jetbrains-mono 5.3.0, OFL-1.1 | `package/files/jetbrains-mono-latin-wght-normal.woff2` | `18be452724bfdc236c074ca94a249a7f41a86752c7d04ab258ce9ed5651f6a7e` |
| `mermaid/chunks/mermaid.esm.min/chunk-3DCBE5TA.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-3DCBE5TA.mjs` | `eb500a4d627942cced3faed23276edfd14af317fe0d924a1eadb4385b19d1ed5` |
| `mermaid/chunks/mermaid.esm.min/chunk-3NO356PZ.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-3NO356PZ.mjs` | `956e6f67c3d51b1c064e26bacfb8c9f28ab84b4056c449a7ed4bd0c9a509279e` |
| `mermaid/chunks/mermaid.esm.min/chunk-5LJW3EUZ.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-5LJW3EUZ.mjs` | `38bcc0ce372e2f92a618f4c4498a47fb61603a7e44711d511e58085130890ba4` |
| `mermaid/chunks/mermaid.esm.min/chunk-767MNKTJ.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-767MNKTJ.mjs` | `fc489e5817149b535119c6b6935f1108429f148fc84ff1bc6603d74dbf59997a` |
| `mermaid/chunks/mermaid.esm.min/chunk-A3LLD7C6.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-A3LLD7C6.mjs` | `6875efa0bd8da71daacdf1f1ce7c103ee6f009d8f6e93e03ae203a7fbe5721a8` |
| `mermaid/chunks/mermaid.esm.min/chunk-AEP47HME.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-AEP47HME.mjs` | `6c4601d48fe74d66c567c476531a2fb5e10bb4f01a1acf244ed6e98131cfc84c` |
| `mermaid/chunks/mermaid.esm.min/chunk-C7QCCU7L.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-C7QCCU7L.mjs` | `74083b3f53d061e629f6027972b79bf0050d85a1f5d8bd6c1bbeec05e4560651` |
| `mermaid/chunks/mermaid.esm.min/chunk-CG7VIXT6.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-CG7VIXT6.mjs` | `9007f17811827a6f3b2edd7a0dd4f7d10c83a2d38dcc765e85576fe8048aab4a` |
| `mermaid/chunks/mermaid.esm.min/chunk-EB7S5WDG.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-EB7S5WDG.mjs` | `c9f8ebe7deb31faf6ccdca976d23370fbc29f51ef624accbb41c9b1a75379b35` |
| `mermaid/chunks/mermaid.esm.min/chunk-FRYFDGAD.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-FRYFDGAD.mjs` | `ea78aea23f41e1706cd22bf40183aa0401f6c83561fbd418f9fd1af59a88e5c9` |
| `mermaid/chunks/mermaid.esm.min/chunk-H3Y7VZGV.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-H3Y7VZGV.mjs` | `eadd924ab02fd29ecf1f88f40b266e62876b8be3759b21cbd6c762535ccaf86c` |
| `mermaid/chunks/mermaid.esm.min/chunk-IJTDMCXQ.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-IJTDMCXQ.mjs` | `c4b493138700060a3cebd9edd00350c8c81501d550f18e77c81b98d9e01e44ba` |
| `mermaid/chunks/mermaid.esm.min/chunk-JENJ2NYI.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-JENJ2NYI.mjs` | `1698aaf962283fd21b0b617977ab5ddc4daf8cc4f8cfbd0296dbbc457329021c` |
| `mermaid/chunks/mermaid.esm.min/chunk-KNGDTZMA.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-KNGDTZMA.mjs` | `7d0dad943ed12a07dc7505942e81ce2c05138c5059a0ccd0748bde4f706618d1` |
| `mermaid/chunks/mermaid.esm.min/chunk-NXZFCOWJ.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-NXZFCOWJ.mjs` | `8260d2a7c20ac4c353114f407215cffae82d8a0f1d0565566376690d8b6b5cdc` |
| `mermaid/chunks/mermaid.esm.min/chunk-NYALJP3A.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-NYALJP3A.mjs` | `08b09cb8a7a9d8d279bf9c2d2dcfca255cd1da52386966f4a1947d056506035f` |
| `mermaid/chunks/mermaid.esm.min/chunk-PNVTB6QF.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-PNVTB6QF.mjs` | `72edd915f0bad161850b7bcc24120e56a2a426a4b700d5b278723a1de3c7ad7e` |
| `mermaid/chunks/mermaid.esm.min/chunk-Q7AU6FSL.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-Q7AU6FSL.mjs` | `d3b8c6bc644d146c1abf96c8da885b451c4fb20183b734846df069803d6e7067` |
| `mermaid/chunks/mermaid.esm.min/chunk-SVHOGJPR.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-SVHOGJPR.mjs` | `0f77b45afaa6dac051e01fa7df8baa4baef8850e39b1ae6ab2aea20837a0f9f4` |
| `mermaid/chunks/mermaid.esm.min/chunk-UCIVM6JH.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-UCIVM6JH.mjs` | `88904f47c77e700d06ce62e393e99ef854dec7679e9aab0ed359a14d88d2de2f` |
| `mermaid/chunks/mermaid.esm.min/chunk-UGEUIIAL.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-UGEUIIAL.mjs` | `edbb31fb80c9c33063c02a2eeed6bf434f198172c3dc26cda9dee64a384bdbdd` |
| `mermaid/chunks/mermaid.esm.min/chunk-V3YWWTDH.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-V3YWWTDH.mjs` | `b2b4c78815b6611811d324dd0fce8f765d4e5778d0af4e9f7a65804b5b4e07f7` |
| `mermaid/chunks/mermaid.esm.min/chunk-VHEAKMU3.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-VHEAKMU3.mjs` | `b6057af86f6b44594321399ae0863c7bb120abd9b5c8fd4a9ed615582e5c24f2` |
| `mermaid/chunks/mermaid.esm.min/chunk-VLFMOWSA.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-VLFMOWSA.mjs` | `5c6a2e5a90b03d333426f42c383842c17d75d845dd2a97731dc83fe130d150fd` |
| `mermaid/chunks/mermaid.esm.min/chunk-Z2IEFKAF.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-Z2IEFKAF.mjs` | `57b5977d324fba755d3c0ff8d8b3d0955be514424e0a9054771d4605db4127d5` |
| `mermaid/chunks/mermaid.esm.min/chunk-ZJBQKVUR.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/chunk-ZJBQKVUR.mjs` | `03d1c96eb76a82040ca1261c369aa22809ef4c773bea0640ce540c34f0a9786e` |
| `mermaid/chunks/mermaid.esm.min/classDiagram-v2-OX5G5VGB.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/classDiagram-v2-OX5G5VGB.mjs` | `2cc345485915684fff411ad7b8596004810a41f395602bbbd1e80abfdb2631d3` |
| `mermaid/chunks/mermaid.esm.min/dagre-75NMZP4T.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/dagre-75NMZP4T.mjs` | `9a247fdb41ac6fdbdae6830225dcb113d7dc81a2bb6782638f26cedfe7e1fa80` |
| `mermaid/chunks/mermaid.esm.min/erDiagram-EZESABAN.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/erDiagram-EZESABAN.mjs` | `b4061b14d9e4174d770509a568006fd67bf6737a8e551b6b3c91d09e28e07c6c` |
| `mermaid/chunks/mermaid.esm.min/flowDiagram-MIYXRJYK.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/flowDiagram-MIYXRJYK.mjs` | `332dbde9adb8bb27c90c49be982bd15ac5a518309b7031b8a5f8a3452b50b9bf` |
| `mermaid/chunks/mermaid.esm.min/sequenceDiagram-7K4MKO6P.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/sequenceDiagram-7K4MKO6P.mjs` | `f180d70c33ef7ce61660f78ae1e406af3131fe0b75ba6d9ee80a8febcfac8463` |
| `mermaid/chunks/mermaid.esm.min/stateDiagram-v2-7EDNTZT3.mjs` | mermaid 12.3.0, MIT | `package/dist/chunks/mermaid.esm.min/stateDiagram-v2-7EDNTZT3.mjs` | `918a1ffe24de5590f05d080e257fa9c67cc1b25c096df63a70379eab7db8e126` |
| `mermaid/mermaid.esm.min.mjs` | mermaid 12.3.0, MIT | `package/dist/mermaid.esm.min.mjs` | `7825d4f50b7725798246bddd67ea229d12e0bd1a0e9edc67ba0c9ca9ff2e4e2b` |

The tarballs and their integrity, from `https://registry.npmjs.org/<name>/<version>`:

- https://registry.npmjs.org/preact/-/preact-10.29.8.tgz
  `sha512-ej2aVZ+vZ8WO7tvlQWRM9N63A0KzF9q4mWJfDUHgYaIofWY9hu74QdnQrjoPMmZi2/nZ5gN0bJCQF49xQqx09Q==`
- https://registry.npmjs.org/htm/-/htm-3.1.1.tgz
  `sha512-983Vyg8NwUE7JkZ6NmOqpCZ+sh1bKv2iYTlUkzlWmA5JD2acKoxd4KVxbMmxX/85mtfdnDmTFoNKcg5DGAvxNQ==`
- https://registry.npmjs.org/marked/-/marked-18.0.14.tgz
  `sha512-mBHK6FBHuBAlhgRe88w9F0O1AbwwXJUcQibUbC/QcdTbVGAD7aWza+xt3N6oT/jCZx3/OMeS+8rnuiHZcQ9s7A==`
- https://registry.npmjs.org/@fontsource-variable/inter/-/inter-5.3.0.tgz
  `sha512-OupL48va4JNofb97w6NYeF9S7W/kHNKM0Er8Dem5nqi4jeOLrVJDoE8tZEpnMJmtkvNbB1EIPPwHcdkF6b1oUA==`
- https://registry.npmjs.org/@fontsource-variable/jetbrains-mono/-/jetbrains-mono-5.3.0.tgz
  `sha512-F32xpS2NsGYoQi2ADSkKTgpJj7ozajsGgDJ8woTnqjmIB+dxDIqImjl4pXZVEExu8UFZ2ndhmX18EBS/hdz3Lw==`
- https://registry.npmjs.org/mermaid/-/mermaid-12.3.0.tgz
  `sha512-4113TdXeLAsMruJ79OpFL5O8+LTFXhQqZ260rF3tgUmiNAtRm4Uume04I+65PRN6yZ69J4f8rVYWW8zRk65UYw==`

The fonts are for the keel look, Inter for the chrome and prose and JetBrains
Mono for ids and code, and for the mono look, JetBrains Mono for everything.
Each is one variable woff2, weights 100 to 900 (Inter)
and 100 to 800 (JetBrains Mono), cut by Fontsource to the Latin range that
the `@font-face` rules in `style.css` name as their `unicode-range`; a
character outside it is drawn in the system face that follows in the stack.
Inter is 48,256 bytes and JetBrains Mono 40,404. There is no italic: the
browser slants the upright face. Each font's licence, the SIL Open Font
License 1.1 with its copyright line, is the `LICENSE` from its tarball,
beside it as `<font>.LICENSE.txt`.

To take a new release: download its tarball with curl, check it against
the registry's `integrity` (`openssl dgst -sha512 -binary <tgz> | base64`),
copy the file out unchanged, and update this table and the test. The
page's modules are type-checked against the same releases:
`web/package.json` pins each at the version above, for its types, and a
test checks that the two agree. Update its pin with `npm install
--ignore-scripts --save-exact <name>@<version>` in `web/`, and check that
the lockfile's `integrity` for it is the one above.

`hooks.module.js` imports `preact` by its bare name, which the page's import
map resolves to `/static/vendor/preact.module.js`. `preact.module.js`,
`hooks.module.js` and `marked.esm.js` end with a `sourceMappingURL` comment;
the maps are not vendored, so a browser's developer tools find none.

`mermaid/` is part of mermaid's minified ES module build, the files under
`package/dist/` at the same paths, which import each other by relative
path: `mermaid.esm.min.mjs`, what it imports as it loads, and what five
kinds of diagram import when one is drawn: flowchart, sequence, class,
state and ER, with the dagre layout they use. That is 33 files, 1,149,783
bytes of the release's 5.4 MB. Every other kind of diagram, the other
layouts (elk alone is 1.6 MB) and KaTeX, for maths in labels, are left out;
a diagram that needs one fails to import it, and the page shows its text
as a code block. To take a new release, find the files again by following
the imports from `mermaid.esm.min.mjs` and from those five kinds'
`<kind>Diagram-*.mjs` and `dagre-*.mjs` (their names carry a hash, which
changes with each release), and replace the directory whole. A test checks
that every file one imports as it loads is served.

The files in `mermaid/` are committed as they are in the tarball, and the
table's hashes are theirs. build.rs gzips them and the other libraries
into the binary, and serve sends them gzipped, with `Content-Encoding:
gzip`, to a request that takes gzip, as every browser's does; it unzips
them for one that does not. The test checks each file as it unzips.

mermaid's licence, MIT, is the `LICENSE` from its tarball, beside it as
`mermaid.LICENSE.txt`. The minified build bundles code from its dependencies, under their own
licences: most are MIT, d3 is ISC, DOMPurify is MPL-2.0 or Apache-2.0, and
chevrotain is Apache-2.0 (elkjs, EPL-2.0, is in the elk file, which is
left out). The files keep only the banners esbuild keeps, such as
DOMPurify's. `web/package.json` also pins
`type-fest`, which mermaid's types import and its package does not install.

The bundled code is at the versions mermaid was built with, not the ones
npm resolves in `web/package-lock.json`: mermaid 12.3.0 bundles DOMPurify
3.4.17 and lodash-es 4.18.1. `web/vendor-inventory.json` lists each package
a file's banner names, with the text in that file that gives its version.
`web/advisories.js` (CI's `advisories` job) checks that inventory against
the files, and checks the registry's advisories against the releases in
the table above, the bundled packages and the lockfile; an advisory that
does not apply is excepted, with its reason, in
`web/advisory-exceptions.json`. To take a new mermaid release, update the
inventory with the files, and run `node advisories.js` in `web/`: an
exception that no longer matches an advisory fails, and is removed.
