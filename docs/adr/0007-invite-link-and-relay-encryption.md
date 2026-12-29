---
status: accepted
---
# One new invite link, and encrypted relay rooms

On 2026-12-29 the owner decided that the invite link changes once for both #435 (encryption) and
#485 (notes only, [ADR 0006](0006-mobile-scope.md)), and accepted the design below with the four
decisions at the end. Nothing here is built yet. Encryption is built after the Mobile readiness
milestone, and until then the relay stores projects unencrypted
([product definition](../product-definition.md), section 9).

## Today

- A shared project has two relay rooms: one for the graph and one for the scene. Each has its own
  token.
- The link is `cboard://join?` with `relay`, `room`, `token`, `scene_room` and `scene_token`.
  Unknown parameters are ignored. A `#` fragment would be read as part of the last value, so new
  data goes in query parameters.
- A joining app takes the project id and title from the graph room.
- The relay reads what it stores. It compares version vectors, merges a room's updates, checks that
  a file's name is the SHA-256 of its bytes, and forwards a file notice only if it has the file.

## Part 1: the link (built with #485)

| Parameter | Holds | Used |
|---|---|---|
| `project` | the project id | from #485 |
| `name` | the project title | from #485 |

- With `project` and `name`, joining with notes only needs nothing from the graph room. The title
  cannot go into the scene document, because older versions reject a scene with unknown roots.
- The other five parameters stay as they are. Old links keep working and
  download everything. An old app that gets a new link ignores the new parameters and downloads
  everything.
- The relay protocol does not change for #485.
- **Encrypted links are reserved now.** They start with `cboard://join-encrypted?`. From #485 on, an
  app that cannot decrypt answers "This project is encrypted. Update cboard to join it" before it
  contacts the relay.

### Notes only

- The device joins and syncs only the scene room.
- It keeps the graph room's id and token, so that the graph can be downloaded later.
- It never opens a graph room loop, so it can never send an empty graph. The choice is stored, so
  that this also holds after a restart.
- It does not share the project again with new rooms, because it would upload an empty graph.
- A link without `scene_room` or `project` offers everything only.
- Joining still refuses to take over a local project that is not linked to the same room. The one
  exception is the re-link of an encrypted link, under "Old relays, old apps and shared projects".

Known limits: a later rename does not reach a notes-only device. Neither does archiving or
restoring, which also travels in the graph room.

## Part 2: encrypted rooms (built after the milestone)

### Key and messages

- The sharing computer makes a key of 32 random bytes and puts it in the link as `key`, in
  base64url.
- The key is stored locally next to the share tokens. Like them, it is left out of `.cboard`
  exports. It is never sent to the relay and never logged.
- HKDF-SHA256 derives a separate key for each room and purpose: updates, live messages, files and
  file names.
- Each message is sealed with XChaCha20-Poly1305, with a random 24-byte nonce and a format version
  byte. The room id, kind and version are authenticated with it, and for a snapshot also the number
  it covers. A message cannot be moved to another room or kind.

**Key check.** A wrong key, even one damaged character, opens nothing and must not look like many bad
messages.

- When a room is created, the sharer stores a small sealed key-check record in it. The relay never
  merges or removes it and sends it first.
- Before a client handles, uploads, merges or re-links anything, it opens this record. If it cannot,
  it says "This link is damaged" and changes nothing, on the device or on the relay.

### Position and catch-up

The relay cannot compare versions. It numbers the stored messages of each room.

1. A client asks for everything after its position.
2. It imports the messages. Importing one twice is harmless in Loro.
3. It uploads what the relay does not have yet and gets the number back as a receipt.

- **Position.** The highest number N such that every message up to N is handled and saved, in the
  same database transaction as the document. Handled means imported, or skipped as a bad message. A
  client that lost its position starts from 0.
- **A receipt only marks the client's own upload as done. It never moves the position.** If another
  device's message 11 is lost with the connection and the client's own upload gets receipt 12, the
  client must still ask for 11.
- A message that Loro holds as pending is not handled. The position stays before it, and later
  messages are still imported.
- If a snapshot header shows changes that the client lacks, the client downloads that snapshot and
  everything after it.

**Relay restored from a backup.** Numbers can then be used again, so a number alone proves nothing.

- The client keeps a hash of the sealed message at its position and sends it with the position. The
  relay compares it with what it stored. For a merged range it keeps the hash of message S with the
  snapshot and sends it with the snapshot. The client stores it with position S.
- If the hash does not match, or the relay does not know the number, the client drops its position
  and receipts, reads from 0 and uploads whatever the relay's data lacks.
- If the position lies inside a merged range, the relay sends the snapshot and everything after it.
- A receipt above the position also keeps the hash of the upload. If catch-up does not return that
  message at that number, and no snapshot holds it, the client uploads it again.

**Bad messages.** The relay cannot test an update before it stores it. These rules cover single
updates, not snapshots.

- An update that cannot be opened or imported is skipped, counts as handled and is shown to the user
  once. A later snapshot may drop it. A newer format version is not a bad message: the client stops
  there and asks to be updated.
- A message may stay pending after the client has everything up to the newest number. The client
  then reads once more from 0. If it is still pending, a snapshot may cover S and list such numbers
  as exceptions. So one bad message cannot block merging for good, and a merely late one is not
  merged away.
- The relay keeps the exceptions and sends them at every catch-up. They count as handled, and a
  client still imports them.

### Merging

- A client that has handled every message up to number S, with nothing pending except the
  exceptions it lists, may upload a full-history snapshot that covers S.
- The relay accepts it only if S exists and there is no snapshot at S or newer, in one transaction.
  The one exception is the replacement of a bad snapshot, below.
- The relay keeps one previous generation: the snapshot before the current one, if any, and the
  messages that the current one replaced. A snapshot for a higher S removes it. This gives time to
  recover from a bad snapshot, but not for ever. It costs up to about twice the storage.
- A snapshot carries a small sealed header with the version vector it holds. The relay passes the
  header on without being able to read it, also to clients that are already past S.
- A client that sees a new snapshot opens only the header and compares it with its own document. If
  the snapshot lacks something the client has, the client uploads that again, as in step 3, even if
  it has a receipt for it. This may repeat changes that follow S, which is harmless. It repairs data
  left out by mistake while some device still has it.
- A snapshot larger than a frame goes over HTTP, like a file.

**Bad snapshots.** A snapshot or header that cannot be opened or imported is never skipped.

- The client does not move its position past it and does not merge on top of it. It asks the relay
  for the previous generation.
- A client that has imported that generation and everything after it may upload a replacement for
  the same S. The relay accepts a replacement of the current snapshot only while the previous
  generation is still kept, and keeps that generation until a later snapshot.
- If the previous generation cannot be read either, the client stops and tells the user.
- A newer format version is not a bad snapshot: the client stops and asks to be updated.

### Files and live messages

- A file's name is HMAC-SHA256 of its SHA-256, so the relay learns neither content nor hash. The
  receiver checks the real SHA-256 after decrypting.
- The relay stores the content type of each upload. In encrypted rooms the client always sends
  `application/octet-stream` and puts the real type inside the sealed data.
- The file size limit and room quota stay, with room for the few bytes that encryption adds. Update
  frames leave the same room.
- Cursors, selections, live strokes and file notices are encrypted too. An encrypted room refuses
  text frames, which the relay forwards today and no current app sends.

### What changes in the relay

The relay knows which rooms are encrypted. For them it does not merge, no longer tests updates
before storing them, does not check a file's name against its bytes, and forwards file notices
without looking for the file. It keeps the key-check record and the previous generation, and sends
them as described above.

It also limits the stored updates of a room, because today's 500 MB quota counts only files. The
limit counts only messages after the current snapshot, without the exceptions. It never refuses a
snapshot, which has only its own size limit. When the limit is reached, clients keep the refused
uploads as not sent, merge and try again.

### What the relay still sees

IP addresses, times, sizes, the number of connections, room ids, and probably which two rooms belong
together. It can delete, hold back or replay old data. It cannot read a message, or forge or change
one unnoticed.

### Known limits of encrypted rooms

- Anyone with the link can delete the rooms, as today, or replace data on purpose. A header that
  lies about its snapshot is not caught.
- The relay can hold back messages, above all the newest ones, from a device that joins. That device
  cannot tell.
- The relay makes the position check. It covers an honest restore from a backup, not a relay that
  lies or replays old data on purpose.

### To settle when it is built

- **Snapshots.** Their size limit. The file limit of 50 MB may be too small.
- **Stored updates.** The size of the limit per room.
- **Local storage.** The relay position, the key and the notes-only choice need a database
  migration with its own sign-off. The notes-only choice is needed already for #485.

### Before it is built

The position, merge and restore rules are first tested as a model with simulated clients and a
simulated relay. The test adds random connection loss, restarts, restores from a backup, bad and
late messages, a damaged key, and merges at the same time. It shows that all clients end with the
same content and that no change is lost while one device still has it. Reviewing the text found nine
gaps in two rounds, so text alone is not proof. What the test finds changes this ADR.

### Old relays, old apps and shared projects

- Creating a room asks for encryption, and the reply must confirm it. An old relay does not, so
  sharing stops with a clear message. It never falls back to unencrypted.
- An old app must not open an encrypted link. Today's parser ignores `key`, so a `key` on
  `cboard://join?` would not stop it. The `cboard://join-encrypted?` prefix does: today's parser
  refuses it with "expected cboard://join?...".
- The prefix alone marks a link as encrypted. A second rule, to refuse any `cboard://join?` link
  with a `key`, is not needed.
- **Re-link.** Today joining refuses a project id that exists on the device, unless that project is
  already linked to the same relay and graph room. So members could not use a new link. When a
  `cboard://join-encrypted?` link names such a project, the app first opens the key-check records of
  the new rooms. Then it asks, shows the new relay and says that the local content will be sent
  there. After a yes it keeps the local document, links it to the new rooms, starts from position 0
  and uploads what they lack. Edits that never reached the old rooms arrive this way. Deleting the
  project and joining again would lose them, so the app never suggests it. Without confirmation
  nothing changes. A notes-only device sends only the scene.
- A project that is already shared stays as it is until the owner chooses to share it again,
  encrypted: new rooms, a new key, an upload and the old rooms deleted. Everyone needs the new link.
  This is never automatic. What an old relay already stored in backups stays readable.
- Everyone with the link has the key. One person cannot be removed. Stopping and sharing again makes
  new rooms and a new key; people who left keep what they already have.

## Not chosen

| Choice | Why not |
|---|---|
| Send version vectors unencrypted | They show who edited how much |
| Let the relay merge | It would need the key |
| A password instead of a key in the link | A password is weak and one more step |
| A key for each person | A separate, larger project |

## Decided by the owner, 2026-12-29

1. The link carries the project's title, although whoever sees the link sees it.
2. The relay keeps one replaced snapshot generation, which costs up to about twice the storage.
3. Newly shared projects are encrypted by default once every current version supports it.
4. The app warns about old unencrypted rooms and offers to share again. It changes nothing
   automatically.
