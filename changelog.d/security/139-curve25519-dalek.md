- The TLS that games use for `https` and `ssl` connections takes
  `curve25519-dalek` 5.1.0, which fixes RUSTSEC-2026-0620. The bug is in
  a backend that FastEmu's builds never turned on (#139).
