# FlashLink Engine shared client core

The Android, Windows and Apple players compile this directory. Make protocol
changes here and rebuild both consumers, including their native bindings. The
public callback structure is shared at build time and is not a stable binary ABI.

## Source history

| Files | Origin | License |
| --- | --- | --- |
| src, CMakeLists.txt | [moonlight-common-c at 8af4562a](https://github.com/moonlight-stream/moonlight-common-c/tree/8af4562af672dd6b9ed28553ead172984fd9a683) | GPLv3, see LICENSE.txt and individual files |
| reedsolomon | Same source revision as the client core | See the notice in rs.c, reproduced in reedsolomon/LICENSE |
| enet | [cgutman/enet at d3a323fc](https://github.com/cgutman/enet/tree/d3a323fc8b9559786ee059205db74e8027c756f7), the revision pinned by the client core | MIT, see enet/LICENSE |

The source import includes the libraries and CMake inputs. ENet is the variant
required by this protocol for IPv6 and retransmission handling. Keep it paired
with the core when reviewing upstream changes.

## FlashLink changes

On 2026-12-13, FlashLink contributors integrated the Android encrypted live
bitrate, frame rate, resolution and cursor control requests and callbacks, the
Windows bridge port offset, and the encrypted RTSP message length fix into one
source tree. Port offsets default to zero. Control result callbacks are optional.
The RTSP parser checks the channel count before writing the Opus mapping.
FlashLink builds the library statically via CMake or ndk-build.

The Windows player explicitly selects PKCS#7 padding for AES-CBC audio
decryption with Mbed TLS. The audio regression test checks the decrypted
payloads against the same fixtures on Mbed TLS and OpenSSL.

The termination callback keeps its original error code. During that callback
`LiWasControlStreamLost()` identifies unexpected control transport failures.
An empty or truncated encrypted RTSP reply reports a connection reset so that
the player can distinguish transport loss from a failed authentication tag.
The video receive loop uses a single ten-second budget for the first complete
key frame, including periods of silence after an incomplete frame.

FlashLink indexes video shards within a reordered FEC block and links
complete in-order blocks directly. Reconstructed data is committed only
after validating the whole batch. The on-wire layout is unchanged.

Review upstream fixes against the pinned revisions above. Keep imports separate
from local protocol changes, update this record and the packaged notices, and
test all three clients before updating a release. The corresponding source and build
scripts are in the matching [FlashLink repository](https://github.com/RicardoMin/FlashLink)
revision under engines/client-core, apps/android and tools/win-player.
