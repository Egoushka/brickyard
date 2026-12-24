# Media seed

Media and screenshots are content-addressed by sha256. The ledger never stores an unhashed screenshot path
as its only identity: a `[[entry.media]]` row records `sha256`, `kind`, an optional `label`, and an optional
`source_path` where the bytes lived when the verdict was recorded.

## Layout when bytes are committed

```text
workspace/media/sha256/<first two hex chars>/<sha256>.<ext>
```

Examples:

```text
workspace/media/sha256/14/146004093f9315eedd1ded3398133355412a41bdbc1bcded5a58fb55d6f69fde.png
```

The same hash is the file's identity and its verification key:

```sh
sha256sum workspace/media/sha256/14/146004093f9315eedd1ded3398133355412a41bdbc1bcded5a58fb55d6f69fde.png
```

## Privacy fence

- Hashes are metadata and may be recorded while the bytes stay outside git.
- Commit media bytes only when cleared for this repository. Private screenshots stay referenced by hash and
  `source_path` until a separate private content repository is proven necessary.
- Never put a secret, token or private URL inside a media file or filename; filenames are hashes only.

The v1 taste seed records three Ledger Mac app shots by sha256 and original scratch path, without copying
their bytes into this public repository.
