Standard license texts from SPDX's license-list-data (`text/<id>.txt`), one per
identifier on the allow-list (deny.toml `[licenses]` + `../js-licenses.json`).

`scripts/oss-inventory.mjs` uses them only for a package that ships no license
file of its own, so the in-app "Open source licenses" page still carries the
license's text. Adding a license to an allow-list means adding its text here:
the generator fails when a package ships no license file and none of the
identifiers in its license expression has a text in this directory.
