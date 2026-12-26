# A README laid out unlike the current one

```console
$ brickyard find "compute a check digit" --limit 1
Algorithms/Luhn.cs:22-38 method Luhn.TryComputeCheckDigit
```

## Try it

```sh
curl -fsSL https://github.com/Egoushka/brickyard/releases/latest/download/install.sh | sh
cd your-repository
brickyard index
brickyard callers CheckLuhnDigit
brickyard show Luhn.IsValid    # a name only this README has
brickyard twins Attest/SinExtensions.cs
brickyard dups | head -n 5
```

```sh
claude mcp add brickyard -- brickyard mcp
```
