BareMetalVI
-----------
This program is free software under the GNU General Public License, version 3 or (at your option) any later
version. See LICENSE.

Button prompts (BAREMETAL_BUTTON_HINTS)
---------------------------------------
The files below were ported in December 2026 from the Silvex engine (https://github.com/zidhuship/silvex), which
took them from WinMac, and were changed here: other names, the Mac's fonts through Core Text in place of Windows
GDI, and the title reached through this project's lifted calls. Both projects are GPL-3.0-or-later. The WinMac
contributors neither made nor checked the changes.

Contains code from WinMac by sahib453 and the WinMac contributors
https://github.com/sahib453/WinMac

    crates/baremetal-formats/src/gfx.rs
    crates/baremetal-formats/src/abc.rs
    crates/baremetal-core/src/pad.rs
    crates/baremetal-game/src/prompts.rs
    crates/baremetal-game/src/prompts/hook.rs
    crates/baremetal-game/src/prompts/mouse_icons.rs
    crates/baremetal-game/src/prompts/nintendo.rs
    crates/baremetal-game/src/prompts/playstation.rs
    crates/baremetal-game/src/prompts/font.rs (its interface; the Core Text reader is new)
    crates/baremetal-hle/src/modules/gameinput_bind.rs, controls-pc.txt
    crates/baremetal-hle/src/modules/gameinput_play.rs, gameinput_camera.rs
    crates/baremetal-hle/src/modules/gameinput_bound.rs, gameinput_labels.rs
    crates/baremetal-hle/src/modules/gameinput_ramp.rs (ramp_steer, from WinMac's gameinput.rs)
    apps/baremetal/src/title_controls.rs (the reads of the title's state), title_look.rs
    apps/baremetal/src/title_state.rs (its seat hold straight from WinMac, commit c8ce7540, January 2027)
    apps/baremetal/src/button_hints.rs (the method and two image offsets)

Not all of it came by way of Silvex. These parts were ported straight from WinMac in January 2027 and changed here:

    the seat hold in title_state.rs: commit c8ce7540 (WinMac's pull request 539)
    ramp_steer in gameinput_ramp.rs: crates/winmac-hle/src/modules/gameinput.rs at commit 54821e14
    the keys by what the player does in gameinput_labels.rs, gameinput_play.rs, prompts.rs, prompts/hook.rs and
        button_hints.rs: commit 0162d6fb (pull request 552)
    room for more icon movies in prompts/hook.rs, after commit a68b64a6 (pull request 383)

WinMac's notice adds this term under section 7 b) of the GPL, version 3: whoever passes on any of that code, in
source or binary form, changed, translated or ported, keeps the two credit lines above in the NOTICE or README of
what is passed on.

Projects before WinMac (BAREMETAL_BUTTON_HINTS and BAREMETAL_CONTROLS_FILE)
-------------------------------------------------------------------------
WinMac's notice says that it took some files over from other GPL-3.0-or-later projects, that they are not its own
work, and that the copyright of their authors is kept. Two of those files were ported here:

    crates/winmac-game/src/prompts/font.rs: crates/baremetal-game/src/prompts/font.rs
    crates/winmac-hle/src/modules/title_controls.rs: apps/baremetal/src/title_controls.rs, title_state.rs,
        title_look.rs

A third, crates/winmac-loader/src/callhook.rs, belongs to the same feature in WinMac. It is not used here: this
project reaches the title through its lifted calls.

WinMac's notice does not name those projects, and neither does this one. WinMac's history says which they are.
