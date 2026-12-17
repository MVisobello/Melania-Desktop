# Optional XWayland adapter build input

The native installed-session experiment uses Smithay 0.7.0. Its default
launch API has no parameters for an absolute XWayland executable and a
per-session Xauthority file. The local adapter adds one explicit,
Unix-socket-only entry point without changing the existing launch API.

The input is the published MIT-licensed `smithay-0.7.0.crate` from the official
crates.io registry. Preserve the upstream `LICENSE.txt` when redistributing
the source. The patch adapts the launch-argument idea from Smithay commit
`b6e1120da13c54f0bdd63ead78ddca3dc71db703`; it intentionally keeps the existing
entry point unchanged and exposes only the narrow authenticated operation.

```sh
python3 scripts/stage-native-xwayland-smithay.py \
  --archive /path/to/smithay-0.7.0.crate \
  --output /path/to/build-dir/smithay-0.7.0-local-auth
```

Staging verifies the archive SHA-256, accepts only the expected crate tree,
and applies the checked-in patch to one source file. It does not install
the adapter, change the normal Cargo dependency graph, start XWayland,
replace the login session, or loosen the compositor's lock policy.
