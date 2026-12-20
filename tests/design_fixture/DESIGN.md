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

## Values

- **Calm surface** — one strong signal at a time; refuses decoration that competes with state.
- **Show the reason** — every gated action explains why; refuses silent blocking.

## Decision rationale

| Decision | Category | Why | Verified by |
|---|---|---|---|
| `--canvas` | perceptual | Deep chart slate keeps bright data legible without glare | contrast 14.55:1 on panel in `styles.css` |
| `--beacon` | semantic | Amber only marks something the owner must decide | audit of role tokens in `styles.css` |

## External verification

- **WCAG 2.2 contrast** — checked text-on-surface pairs against the AA 4.5:1 threshold.
