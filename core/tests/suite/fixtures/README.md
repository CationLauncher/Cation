# Version document fixtures

Three published Minecraft version documents, one per shape the launcher has
to read:

| File | Shape |
| --- | --- |
| `1.6.1.json` | `minecraftArguments`, native classifiers, `extract` |
| `1.13.json` | `arguments` arrays, rule-guarded entries, natives as artifacts |
| `1.21.8.json` | Current shape: `arguments`, 54 rule-guarded libraries |

Each file is the document Mojang serves for that version, downloaded from
`piston-meta.mojang.com` via `version_manifest_v2.json` and committed
verbatim. They are checked in so `cargo test` stays offline and so a new
snapshot cannot change what the suite asserts.

To refresh one, look the version up in the manifest and fetch its `url`. Keep
the response unedited: a trimmed document would no longer prove that what the
launcher requires matches what Mojang publishes.

The launcher reads these; nothing here contains game assets.
