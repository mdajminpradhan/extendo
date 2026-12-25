# Extendo display driver (Windows)

A copy of [SudoVDA](https://github.com/SudoMaker/SudoVDA) (MIT / CC0, derived from Microsoft's
Indirect Display Driver sample) at commit `a4b09fa2aa731a964d0cb5d139cb1e6240e4da12`. It is a user-mode (UMDF) indirect display
driver: Extendo asks it to plug in / unplug virtual monitors through IOCTLs, and it removes them
by itself if Extendo stops responding for 3 seconds.

`.github/workflows/build.yml` builds it from this source. Each build is signed with a certificate
created for that build only; its private key is deleted right after signing, so nobody can sign
anything else with the certificate that the installer adds to the machine's trusted certificates.
