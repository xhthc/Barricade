# Live Playtest Screenshots

All screenshots below were captured with unmodified Project Zomboid **Build 42.23.0** (`bda9fe80f6`, `-nosteam`) clients connected directly to `barricade-server` in native Muldraugh. Every PNG is cropped strictly to the inner game viewport with no desktop chrome, window borders, browser UI, or local paths (`04`–`06` are also stripped to `IHDR`, `IDAT`, and `IEND` chunks only).

| File | Dimensions | Commit / Milestone | Scene |
| --- | --- | --- | --- |
| [01-muldraugh-multiplayer.png](01-muldraugh-multiplayer.png) | `1700x467` | `c884cab` (TZ-14B / `v0.1.0-prealpha`) | Two Build `42.23.0` clients outside the Muldraugh spawn house with an open shared door (`0x00C5`) and live `Say` chat overhead (`0x0110` / `0x0111`). |
| [02-inventory-timed-transfer.png](02-inventory-timed-transfer.png) | `1144x682` | `c884cab` (TZ-14B / `v0.1.0-prealpha`) | Timed anti-dupe container transfer (`0x0078`) inside the Muldraugh spawn kitchen showing the vanilla green progress bar. |
| [03-equip-and-inventories.png](03-equip-and-inventories.png) | `1700x467` | `c884cab` (TZ-14B / `v0.1.0-prealpha`) | Two-client Fire Axe equip synchronization (`0x0013 Equip`) and live worn inventories outside the spawn house. |
| [04-muldraugh-trees-zombies.png](04-muldraugh-trees-zombies.png) | `1270x719` | `093585d` (TZ-20 / M3 `--zombies`) | Lush seasonal `IsoTree` trunks and canopies, bushes, chain-link fence, and live outdoor zombies approaching `dev2` armed with a Fire Axe. |
| [05-highway-streaming-zombies.png](05-highway-streaming-zombies.png) | `1266x709` | `093585d` (TZ-20 / M3 `--zombies`) | Expanded four-lane Muldraugh highway streaming continuously past `x=10640` (`0x0027` recentering) with `dev1` and live roadside zombies. |
| [06-first-kill-death-screen.png](06-first-kill-death-screen.png) | `1258x699` | `093585d` (TZ-20 / M3 `--zombies`) | First live zombie kill and `0x0016 PlayerDeath` summary screen for `dev2` (`"Survived 14m 48s, killed 1 zombie"` / `"Вы выжили 14 минут, 48 секунд. Вы убили 1 зомби."`). |

Verification records for every screenshot live in [docs/STATUS.md](../../docs/STATUS.md).
