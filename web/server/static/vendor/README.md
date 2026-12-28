# Files of others

Taken unchanged from the official npm packages, and the last from a release of code-server. `tests/page.rs` checks them against
`SHA256SUMS`.

| Package | Version | Licence | Integrity of the package, as npm gives it |
|---|---|---|---|
| [`@xterm/xterm`](https://registry.npmjs.org/@xterm/xterm/-/xterm-6.0.0.tgz) | 6.0.0 | MIT, `xterm/LICENSE` | `sha512-TQwDdQGtwwDt+2cgKDLn0IRaSxYu1tSUjgKarSDkUM0ZNiSRXFpjxEsvc/Zgc5kq5omJ+V0a8/kIM2WD3sMOYg==` |
| [`@xterm/addon-fit`](https://registry.npmjs.org/@xterm/addon-fit/-/addon-fit-0.11.0.tgz) | 0.11.0 | MIT, `addon-fit/LICENSE` | `sha512-jYcgT6xtVYhnhgxh3QgYDnnNMYTcf8ElbxxFzX0IZo+vabQqSPAjC3c1wJrKB5E19VwQei89QCiZZP86DCPF7g==` |
| [code-server](https://github.com/coder/code-server/releases/tag/v4.151.0), of which it is VS Code's `service-worker.js` | 4.151.0, with VS Code 1.151.0 | MIT, `vscode/LICENSE` | SHA-256 of the archive for amd64: `91df6a8166151ff511b353a9e6b55eb07ac510c72f22d1ec2b6283e97a3bdd1a` |

To update: `npm pack @xterm/xterm@<version>` in an empty directory, compare
`openssl dgst -sha512 -binary <file> | base64 -w0` with `npm view @xterm/xterm@<version> dist.integrity`,
copy `lib/xterm.js`, `css/xterm.css` and `LICENSE`, and make `SHA256SUMS` again with
`sha256sum */* > SHA256SUMS`. The same goes for the addon.

`vscode/service-worker.js` is what the service itself hands out at the address of an editor: see `src/ports/worker.rs`. It has to be
the one of the version in `src/editor/pinned.rs`, from
`lib/vscode/out/vs/workbench/contrib/webview/browser/pre/service-worker.js` in the archive, whose `lib/vscode/product.json` has the
commit. `vscode/LICENSE` is `LICENSE.txt` of [VS Code](https://github.com/microsoft/vscode/blob/1.151.0/LICENSE.txt). With a new
version, that of the version before stays beside it for editors that still run.
