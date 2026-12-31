# Muldraugh playtest screenshots

These six viewport captures show unmodified Project Zomboid `42.23.0 bda9fe80f6` clients connected directly to `barricade-server` with `-nosteam`. TZ-11 established the two-client scenario. Images 01–03 show the later TZ-14B session; 04–06 show the `093585d` zombie playtest.

The [English](../../README.md#screenshots) and [Russian](../../README_RU.md#скриншоты) galleries pair 01 with 02 and 04 with 05. Expand the gallery for 03 and 06. All six predate clothed zombies, playable vehicles and the forest fix confirmed on `9754341`.

| File | Dimensions | Commit / Milestone | Scene |
| --- | --- | --- | --- |
| [01-muldraugh-multiplayer.png](01-muldraugh-multiplayer.png) | `1700x467` | `c884cab` (TZ-14B / `v0.1.0-prealpha`) | Two Build `42.23.0` clients outside the Muldraugh spawn house with an open shared door (`0x00C5`) and live `Say` chat overhead (`0x0110` / `0x0111`). |
| [02-inventory-timed-transfer.png](02-inventory-timed-transfer.png) | `1144x682` | `c884cab` (TZ-14B / `v0.1.0-prealpha`) | Timed anti-dupe container transfer (`0x0078`) inside the Muldraugh spawn kitchen showing the vanilla green progress bar. |
| [03-equip-and-inventories.png](03-equip-and-inventories.png) | `1700x467` | `c884cab` (TZ-14B / `v0.1.0-prealpha`) | Two-client Fire Axe equip synchronization (`0x0013 Equip`) and live worn inventories outside the spawn house. |
| [04-muldraugh-trees-zombies.png](04-muldraugh-trees-zombies.png) | `1270x719` | `093585d` (TZ-20 / M3 `--zombies`) | Seasonal trees and bushes by the fence. Zombies approach `dev2`, who carries a Fire Axe. |
| [05-highway-streaming-zombies.png](05-highway-streaming-zombies.png) | `1266x709` | `093585d` (TZ-20 / M3 `--zombies`) | Expanded four-lane Muldraugh highway streaming continuously past `x=10640` (`0x0027` recentering) with `dev1` and live roadside zombies. |
| [06-first-kill-death-screen.png](06-first-kill-death-screen.png) | `1258x699` | `093585d` (TZ-20 / M3 `--zombies`) | First live zombie kill and `0x0016 PlayerDeath` summary screen for `dev2` (`"Survived 14m 48s, killed 1 zombie"` / `"Вы выжили 14 минут, 48 секунд. Вы убили 1 зомби."`). |

The next planned set covers vehicles, the forest and the Admin Panel in the English Build `42.23.0` client. See the [playtest log](../../docs/STATUS.md) for later results.

The screenshots document interoperability with Project Zomboid. The project’s code licenses do not cover the game artwork. We will remove screenshots at the rights holder’s request.
