# MusicBox

A terminal music player that plays the audio files of one chosen folder, with keyboard and mouse control.

## Language

**Track**:
An audio file in the current **Library** folder that can be played.
_Avoid_: Song, file, item

**Library**:
The set of **Tracks** found in the currently chosen music folder.
_Avoid_: Playlist, collection

**Favorites**:
The **Tracks** the user has starred, kept across sessions.
_Avoid_: Starred, bookmarks, likes

**Play history**:
The persistent list of recently played **Tracks**, shown in the History view.
_Avoid_: Recents, log

**Skip-back stack**:
The **Tracks** played during the current session, used by "previous" to return to the track played before the current one.
_Avoid_: Session history, back stack

**Command palette**:
The list of slash commands that opens when the search bar starts with `/`.
_Avoid_: Command menu, slash menu
