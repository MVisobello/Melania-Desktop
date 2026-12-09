# Public Canonical signed Release transport fixtures

Both public files are byte-for-byte Canonical Ubuntu snapshot responses
for the exact historical archive cohort already required by the diagnostic
Noble Mesa lock. They are *signatures and public archive metadata*, not key
material, an additional trust root, compiled packages or index payloads.

| File | Bytes | SHA256 |
| --- | ---: | --- |
| noble-updates.InRelease | 126125 | 9d4f4371a10ab9d6210c4cc1c2be3bce6f650aaabce43c654bf1b810adb0b915 |
| noble-security.InRelease | 126127 | 48244416c2ef14cc7aff0da4cd845bfcdcc89173c817ae1fced363831098663b |

- Updates: signed archive Date 2026-10-16 21:48:24 UTC; exact bytes recovered
  from [Canonical T001000Z](https://snapshot.ubuntu.com/ubuntu/20261017T001000Z/dists/noble-updates/InRelease)
  and independently before the previous index transport failure.
- Security: signed archive Date 2026-10-16 21:47:36 UTC; exact bytes recovered
  from [Canonical T060000Z](https://snapshot.ubuntu.com/ubuntu/20261017T060000Z/dists/noble-security/InRelease)
  and [the previous evening](https://snapshot.ubuntu.com/ubuntu/20261016T230000Z/dists/noble-security/InRelease),
  matching the unchanged original T000000Z lock.
- Both real clear-signatures independently verify exactly the configured
  [Ubuntu Archive Automatic Signing Key (2018)](https://documentation.ubuntu.com/security/software-integrity/archive-verification/),
  fingerprint F6ECB3762474EDA9D21B7022871920D1991BC93C. Keep exact bytes
  (no newline/encoding conversion). Do not regenerate, re-sign or adjust
  the checked historical metadata policy.
- Existing acquisition still checks exact SHA/size, full OpenPGP signature,
  pocket and exact signed AMD64 Main index SHA/size, before judging the whole
  pinned package closure/ABI. A cache entry by itself is not admission. A
  missing, symlink, malformed or corrupted envelope fails closed before it
  can fetch that pocket's index or enable package/target execution.
- No full index is vendored. The updates plain index at T001000Z and its
  signed content-addressed index at T020000Z matched the original
  `1fc5257d4134136bc584d6664627cf7b3bdda9043bd5e05f5ec4c7d29f88170a`.
  Security signed by-hash paths at T001000Z and T020000Z matched
  `b7be9a8de79bb585c392b22793d20c1e13eca0db3257c031823142c896d76228`.
  Noble release Main index continues through the stable archive URL, SHA
  `2a6a199e1031a5c279cb346646d594993f35b1c03dd4a82aaa0323980dd92451`.

## Compressed security index

Only the exact historical **noble-security main/binary-amd64 Packages.xz**
is carried by this disposable probe. The public Canonical dated snapshot
`20261017T060000Z/dists/noble-security/main/binary-amd64/Packages.xz`
provided the original **1,143,768 bytes**, SHA-256
`b7be9a8de79bb585c392b22793d20c1e13eca0db3257c031823142c896d76228`.
It matches the unique signed size/hash row of the neighbouring
`noble-security.InRelease` (Suite noble-security, Codename noble; dated
2026-10-16 21:47:36 UTC). No package or executable is included.

Only the dedicated probe passes `--security-index-fixture`. The unmodified
Canonical archive signer, signed Release-to-index binding, exact package
lock/size checks and complete ABI/launch gates must still pass every run.
Missing, nonregular, symlinked or nonmatching fixture inputs fail closed.
Noble and Noble updates still use the existing transport. This does not
change any deadline or trust policy or imply the guest ran.
