# Files of others

Taken unchanged from the official npm packages. `tests/page.rs` checks them against `SHA256SUMS`.

| Package | Version | Licence | Integrity of the package, as npm gives it |
|---|---|---|---|
| [`@xterm/xterm`](https://registry.npmjs.org/@xterm/xterm/-/xterm-6.0.0.tgz) | 6.0.0 | MIT, `xterm/LICENSE` | `sha512-TQwDdQGtwwDt+2cgKDLn0IRaSxYu1tSUjgKarSDkUM0ZNiSRXFpjxEsvc/Zgc5kq5omJ+V0a8/kIM2WD3sMOYg==` |
| [`@xterm/addon-fit`](https://registry.npmjs.org/@xterm/addon-fit/-/addon-fit-0.11.0.tgz) | 0.11.0 | MIT, `addon-fit/LICENSE` | `sha512-jYcgT6xtVYhnhgxh3QgYDnnNMYTcf8ElbxxFzX0IZo+vabQqSPAjC3c1wJrKB5E19VwQei89QCiZZP86DCPF7g==` |

To update: `npm pack @xterm/xterm@<version>` in an empty directory, compare
`openssl dgst -sha512 -binary <file> | base64 -w0` with `npm view @xterm/xterm@<version> dist.integrity`,
copy `lib/xterm.js`, `css/xterm.css` and `LICENSE`, and make `SHA256SUMS` again with
`sha256sum */* > SHA256SUMS`. The same goes for the addon.
