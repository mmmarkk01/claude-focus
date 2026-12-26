# Changelog

## [0.6.0](https://github.com/mmmarkk01/claude-focus/compare/v0.5.0...v0.6.0) (2026-12-26)


### Features

* add `doctor --json`, and exit with 1 when a check fails ([#161](https://github.com/mmmarkk01/claude-focus/issues/161)) ([3b911d5](https://github.com/mmmarkk01/claude-focus/commit/3b911d58171c101978689cd4110852dcd1d30924))
* auto-focus on GNOME with X11 without the extension ([#159](https://github.com/mmmarkk01/claude-focus/issues/159)) ([cd5f985](https://github.com/mmmarkk01/claude-focus/commit/cd5f9853398b014806f0c2fda7addcc9bc113e0e))
* auto-focus on KDE Plasma, Sway and X11 ([#155](https://github.com/mmmarkk01/claude-focus/issues/155)) ([8670e75](https://github.com/mmmarkk01/claude-focus/commit/8670e753b4187aa8ac96da4f62523b325480b5d7)), refs [#17](https://github.com/mmmarkk01/claude-focus/issues/17)
* flash the border on KDE Plasma, Sway and X11 too ([#157](https://github.com/mmmarkk01/claude-focus/issues/157)) ([2b19e9d](https://github.com/mmmarkk01/claude-focus/commit/2b19e9dedc9ce105a178f2d133e46f21e3d9df90)), refs [#153](https://github.com/mmmarkk01/claude-focus/issues/153)
* install with apt or dnf, and set up with claude-focus setup ([#167](https://github.com/mmmarkk01/claude-focus/issues/167)) ([181036f](https://github.com/mmmarkk01/claude-focus/commit/181036fac2c338c3ec12e9a14815fbdb9cc61848))
* keep a debug log of what alerts do ([#136](https://github.com/mmmarkk01/claude-focus/issues/136)) ([c2d4e00](https://github.com/mmmarkk01/claude-focus/commit/c2d4e00b458b2fbeadf6ddfacd07d93171702379))
* only show a banner for alerts right after another one ([#146](https://github.com/mmmarkk01/claude-focus/issues/146)) ([0d4d109](https://github.com/mmmarkk01/claude-focus/commit/0d4d109c76b0d766aaac6edd67ae04f7fa1da666)), refs [#18](https://github.com/mmmarkk01/claude-focus/issues/18)
* recognize more terminals, and let users add their own ([#164](https://github.com/mmmarkk01/claude-focus/issues/164)) ([457b094](https://github.com/mmmarkk01/claude-focus/commit/457b094ccbe4bdfe9b56159860ad1d1eec7e38dd))
* set the color and width of the border ([#158](https://github.com/mmmarkk01/claude-focus/issues/158)) ([0667919](https://github.com/mmmarkk01/claude-focus/commit/0667919efaaa3e9b96880d319a33bf9e11791fdd)), refs [#20](https://github.com/mmmarkk01/claude-focus/issues/20)
* settings per notification type ([#152](https://github.com/mmmarkk01/claude-focus/issues/152)) ([0d36c93](https://github.com/mmmarkk01/claude-focus/commit/0d36c9342c50961b620fec997f556f48cfaf620a))


### Bug Fixes

* check settings that were edited by hand ([#162](https://github.com/mmmarkk01/claude-focus/issues/162)) ([c97fe93](https://github.com/mmmarkk01/claude-focus/commit/c97fe93738a2dfc6bfb35bad22bbd932f124a26e))
* **doctor:** only check what alerts use in this mode and on this desktop ([#142](https://github.com/mmmarkk01/claude-focus/issues/142)) ([cd020da](https://github.com/mmmarkk01/claude-focus/commit/cd020daba9c7a58470411bff6890b82fbb57f54a)), refs [#99](https://github.com/mmmarkk01/claude-focus/issues/99)
* **extension:** focus the terminal when GNOME's overview is open ([#156](https://github.com/mmmarkk01/claude-focus/issues/156)) ([5c5837f](https://github.com/mmmarkk01/claude-focus/commit/5c5837f0ae7727404fce1cba957ae59f942ace08)), refs [#154](https://github.com/mmmarkk01/claude-focus/issues/154)
* **extension:** say in the settings which alerts each choice is for ([#150](https://github.com/mmmarkk01/claude-focus/issues/150)) ([d0497e9](https://github.com/mmmarkk01/claude-focus/commit/d0497e9aa40c5f504951db9f6880b2e472aeddfe))
* **extension:** support GNOME Shell 49, 50 and 51 ([#132](https://github.com/mmmarkk01/claude-focus/issues/132)) ([d887834](https://github.com/mmmarkk01/claude-focus/commit/d88783461d8b831b6f1c4a78e660f7c971e859f1)), refs [#47](https://github.com/mmmarkk01/claude-focus/issues/47)
* **install:** change Claude Code's settings with the binary, not python ([#151](https://github.com/mmmarkk01/claude-focus/issues/151)) ([74890a4](https://github.com/mmmarkk01/claude-focus/commit/74890a4026c26b1e22ab8d2b92240303b6514585)), refs [#26](https://github.com/mmmarkk01/claude-focus/issues/26) [#48](https://github.com/mmmarkk01/claude-focus/issues/48)
* keep the flashing border on its window ([#131](https://github.com/mmmarkk01/claude-focus/issues/131)) ([0b2e699](https://github.com/mmmarkk01/claude-focus/commit/0b2e6996ec1e9a9d57cbb7804c39c8293d1f16d1))
* never hold up Claude Code for more than 4 seconds ([#163](https://github.com/mmmarkk01/claude-focus/issues/163)) ([8858f66](https://github.com/mmmarkk01/claude-focus/commit/8858f669ba0ea4868fa1dfd11cc7015f0a89abce))
* say in the alert when your settings are ignored ([#144](https://github.com/mmmarkk01/claude-focus/issues/144)) ([36679d8](https://github.com/mmmarkk01/claude-focus/commit/36679d86b5219763db9824c99fd0483505247d5a)), refs [#9](https://github.com/mmmarkk01/claude-focus/issues/9)
* uninstall from custom folders, and keep the title setting ([#166](https://github.com/mmmarkk01/claude-focus/issues/166)) ([a79fbbb](https://github.com/mmmarkk01/claude-focus/commit/a79fbbb257874faa4301d2f830dfbea7e16f9f5c))

## [0.5.0](https://github.com/mmmarkk01/claude-focus/compare/v0.4.0...v0.5.0) (2026-12-25)


### Features

* no alert while you're looking at Claude ([#129](https://github.com/mmmarkk01/claude-focus/issues/129)) ([b0c8e14](https://github.com/mmmarkk01/claude-focus/commit/b0c8e148ed46057c0818b59f4921df854f2f04fc))


### Bug Fixes

* raise the window that the session was last typed in ([#128](https://github.com/mmmarkk01/claude-focus/issues/128)) ([62feba6](https://github.com/mmmarkk01/claude-focus/commit/62feba6ac7ef686df78aa2e5efc7f4853bd63b29)), refs [#4](https://github.com/mmmarkk01/claude-focus/issues/4)


### Performance

* send the alert while still looking for the window ([#126](https://github.com/mmmarkk01/claude-focus/issues/126)) ([dd4f09d](https://github.com/mmmarkk01/claude-focus/commit/dd4f09d4c099479a290c37a46b89fedb037c865c)), refs [#2](https://github.com/mmmarkk01/claude-focus/issues/2)

## [0.4.0](https://github.com/mmmarkk01/claude-focus/compare/v0.3.0...v0.4.0) (2026-12-25)


### Features

* show the license and ship those of the bundled libraries ([#124](https://github.com/mmmarkk01/claude-focus/issues/124)) ([30e9ee7](https://github.com/mmmarkk01/claude-focus/commit/30e9ee774dd45bac134d52ea19e1d5d3a01611d5))


### Bug Fixes

* **doctor:** warn about unknown names in notify_types ([#123](https://github.com/mmmarkk01/claude-focus/issues/123)) ([4cbf1e3](https://github.com/mmmarkk01/claude-focus/commit/4cbf1e3fa56fbdb86484d29f5662ad0d1a0863b1)), refs [#101](https://github.com/mmmarkk01/claude-focus/issues/101)
* **install:** say what a missing sound player means ([#121](https://github.com/mmmarkk01/claude-focus/issues/121)) ([bca2fdc](https://github.com/mmmarkk01/claude-focus/commit/bca2fdc73e8ebc82e66182867e0c42102b21b362)), refs [#103](https://github.com/mmmarkk01/claude-focus/issues/103)

## [0.3.0](https://github.com/mmmarkk01/claude-focus/compare/v0.2.2...v0.3.0) (2026-12-25)


### Features

* alert about a second after a prompt opens ([#108](https://github.com/mmmarkk01/claude-focus/issues/108)) ([6918532](https://github.com/mmmarkk01/claude-focus/commit/6918532c64ceb4f866d0c2bb9e64890070558734))


### Bug Fixes

* **doctor:** correct misleading answers in five cases ([#98](https://github.com/mmmarkk01/claude-focus/issues/98)) ([357894c](https://github.com/mmmarkk01/claude-focus/commit/357894c3ea56dc8cefb2e393140c0390aaaa14b3))
* don't let a hung tmux, a closed pipe or an unreadable file break claude-focus ([#119](https://github.com/mmmarkk01/claude-focus/issues/119)) ([f49a366](https://github.com/mmmarkk01/claude-focus/commit/f49a366e852e52b6807466a2b6a1c01449dd4a9e))
* **focus:** say why the window can't be raised ([#107](https://github.com/mmmarkk01/claude-focus/issues/107)) ([a048e90](https://github.com/mmmarkk01/claude-focus/commit/a048e90001685d7da15c97b936271c95ecd98559))
* **install:** check for GNOME without a pipe ([#93](https://github.com/mmmarkk01/claude-focus/issues/93)) ([1805cf6](https://github.com/mmmarkk01/claude-focus/commit/1805cf68b1852b836c456628acf28b790f74e971))
* **install:** no auto-focus warning on GNOME with X11 ([#106](https://github.com/mmmarkk01/claude-focus/issues/106)) ([0499a2f](https://github.com/mmmarkk01/claude-focus/commit/0499a2fb360012d091f6ff6aa4ce987e1c36aadf))
* **install:** no log-out for settings-window-only updates ([#95](https://github.com/mmmarkk01/claude-focus/issues/95)) ([9108f61](https://github.com/mmmarkk01/claude-focus/commit/9108f6151d752af7e6137d5b25361b2eb93304c8))


### Performance

* faster alerts and test notifications ([#97](https://github.com/mmmarkk01/claude-focus/issues/97)) ([362fc9c](https://github.com/mmmarkk01/claude-focus/commit/362fc9ce0013aa01a087de1bf71a790173d3d849))

## [0.2.2](https://github.com/mmmarkk01/claude-focus/compare/v0.2.1...v0.2.2) (2026-12-23)


### Bug Fixes

* **dbus:** stop a hung GNOME Shell delaying alerts by 4 s ([#85](https://github.com/mmmarkk01/claude-focus/issues/85)) ([bef8cbb](https://github.com/mmmarkk01/claude-focus/commit/bef8cbbe21f1fe85719ab4e318235239af880d26))

## [0.2.1](https://github.com/mmmarkk01/claude-focus/compare/v0.2.0...v0.2.1) (2026-12-23)


### Bug Fixes

* **sessions:** stop listing a command that has started as waiting for permission ([#83](https://github.com/mmmarkk01/claude-focus/issues/83)) ([d54c59a](https://github.com/mmmarkk01/claude-focus/commit/d54c59ad24172931db809a54f44dade6d2ca81e2))
