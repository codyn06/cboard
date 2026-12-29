---
status: proposed
---
# One new invite link, and encrypted relay rooms

On 2026-12-29 the owner decided that the invite link changes once for both #435 (encryption) and
#485 (notes only, [ADR 0006](0006-mobile-scope.md)), and that encryption is designed now and built
after the Mobile readiness milestone. **The technical design below still needs the owner's
approval.** Until encryption is built, the relay stores projects unencrypted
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
- Joining still refuses to take over a local project that is not linked to the same room.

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

### What is missing

The relay cannot compare versions. It numbers the stored messages of each room.

1. A client asks for everything after the last number it stored.
2. It imports the messages. Importing one twice is harmless in Loro.
3. It uploads what the relay does not have yet and gets the number back as a receipt.

A client that lost its position starts from 0.

### Merging

- A client that has imported everything up to number S, with nothing pending, may upload a
  full-history snapshot that covers S.
- The relay accepts it only if S exists and no newer snapshot does, in one transaction.
- The relay keeps the replaced messages until the next snapshot. This gives time to recover from a
  bad snapshot, but a second one removes them. It costs up to about twice the storage.
- A snapshot carries a small sealed header with the version vector it holds. The relay passes the
  header on without being able to read it, also to clients that are already past S.
- A client that sees a new snapshot opens only the header and compares it with its own document. If
  the snapshot lacks something the client has, the client uploads that again, as in step 3, even if
  it has a receipt for it. This may repeat changes that follow S, which is harmless. It repairs data
  left out by mistake while some device still has it.
- A snapshot larger than a frame goes over HTTP, like a file.

### Files and live messages

- A file's name is HMAC-SHA256 of its SHA-256, so the relay learns neither content nor hash. The
  receiver checks the real SHA-256 after decrypting.
- The file size limit and room quota stay, with room for the few bytes that encryption adds. Update
  frames leave the same room.
- Cursors, selections, live strokes and file notices are encrypted too. An encrypted room refuses
  text frames, which the relay forwards today and no current app sends.

### What changes in the relay

The relay knows which rooms are encrypted. For them it does not merge, does not check a file's name
against its bytes, and forwards file notices without looking for the file.

### What the relay still sees

IP addresses, times, sizes, the number of connections, room ids, and probably which two rooms belong
together. It can delete, hold back or replay old data. It cannot read a message, or forge or change
one unnoticed. A client warns when the relay's numbers go backwards.

### Known limits of encrypted rooms

- Anyone with the link can delete the rooms, as today, or replace data on purpose. A header that
  lies about its snapshot is not caught.
- The relay can hold back messages, above all the newest ones, from a device that joins. That device
  cannot tell.
- A device can tell that the relay replays old data only when the numbers go backwards.

### To settle when it is built

- **Snapshots over HTTP.** Their size limit, and whether they count towards the room quota (500 MB
  today). Recommended: they count, with their own size limit, because the file limit of 50 MB may be
  too small.
- **Local storage.** The relay position, the key and the notes-only choice need a database
  migration with its own sign-off. The notes-only choice is needed already for #485.

### Old relays, old apps and shared projects

- Creating a room asks for encryption, and the reply must confirm it. An old relay does not, so
  sharing stops with a clear message. It never falls back to unencrypted.
- An old app must not open an encrypted link. Today's parser ignores `key`, so a `key` on
  `cboard://join?` would not stop it. The `cboard://join-encrypted?` prefix does: today's parser
  refuses it with "expected cboard://join?...".
- The prefix alone marks a link as encrypted. A second rule, to refuse any `cboard://join?` link
  with a `key`, is not needed.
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

## Open questions for the owner

1. **Should the title be in the link?** Whoever sees the link sees it. Recommended: yes, the link
   already gives access to the whole project.
2. **Should the relay keep one replaced snapshot generation?** It costs up to twice the storage.
   Recommended: yes.
3. **Should newly shared projects be encrypted by default?** Recommended: yes, once every current
   version supports it.
4. **Should the app warn about old unencrypted rooms?** Recommended: yes, with an offer to share
   again and no automatic change.
