# Shared package scaffolding

Shared by the Kindle app repositories, which each keep a copy. `pkg-build.sh`
puts the files into the `.kpkg` (`common/`, `waf/waf-base.*`, and
`$PKG_ID/scripts/pkg-lib.sh`).

- `pkg-lib.sh` — Kindle-side install/launch/register/uninstall helpers.
  POSIX `sh` (Kindle ash). Each package has a `pkg.env` of IDs/paths.
- `load.sh` — locates `pkg-lib.sh` + `pkg.env` from a package-root script. kpod
  does not use it; its root scripts do this inline.
- `waf-base.js` / `waf-base.css` — ES5/CSS2 helpers (Kindle object, LIPC
  JSON cmd, `status.json` poll). Loaded before the package's own scripts
  and `style.css`. `setError` fills `#error` and hides it when the text
  is empty.
