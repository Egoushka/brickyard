---
name: fixture
description: A fixture design.
colors:
  ink: "#090c0b"          # canvas
  live: "#7bd9d0"
typography:
  label: { fontSize: "12px", fontWeight: 600 }
rounded: { s: "8px" }
components:
  button-primary: { backgroundColor: "{colors.live}", rounded: "{rounded.s}" }
---

# Fixture design

## Overview

A living field of real state.

## Tokens

| Token | Value |
|---|---|
| `--canvas` | `oklch(0.18 0.02 250)` |
| `--gap` | `8px` |
