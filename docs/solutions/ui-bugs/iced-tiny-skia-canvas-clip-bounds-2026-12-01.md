---
title: Canvas Graphs Render Only Text Under the Iced 0.14.0 tiny-skia Backend
date: 2026-12-01
category: ui-bugs
module: downloads-graphs
problem_type: ui_bug
component: tooling
symptoms:
  - Live graph cards show their scale and window labels but no lines, fills, bars, or grid
  - The same canvas renders correctly with the default wgpu backend
  - Reproduces with ICED_BACKEND=tiny-skia and on machines without a usable GPU
root_cause: dependency_bug
resolution_type: dependency_update
severity: medium
related_components:
  - iced
  - canvas
  - metric_graph
tags:
  - iced
  - tiny-skia
  - canvas
  - software-rendering
  - graphs
---

# Canvas Graphs Render Only Text Under the Iced 0.14.0 tiny-skia Backend

## Problem

The downloads page graphs (src/app/components/metric_graph.rs) are drawn with an iced canvas. Under the software renderer, iced_tiny_skia 0.14.0, each card showed only its canvas text. Every path (grid lines, baseline, area fill, line, bars, and the newest-point dot) was missing.

## Root Cause

iced_tiny_skia 0.14.0 stores a canvas primitive group's clip bounds already multiplied by the widget translation (Layer::draw_primitive_group), then multiplies by the group transformation again when drawing (lib.rs, the layer primitives loop). A canvas away from the window origin gets a clip rectangle about twice as far from the origin as the widget really is. Primitives outside that rectangle are skipped. Canvas text uses a separate text group, so labels still appeared, which made the canvas look partly broken rather than missing.

The loading wheel is unaffected only by accident. It is small and sits where the doubled rectangle still overlaps it.

## Solution

Use iced_tiny_skia 0.14.1. It drops the second transformation and fixes cached-group damage bounds the same way. Cargo.lock pins the patch release. Only that package entry changed, and 0.14.1 has the same dependency list as 0.14.0.

## Verification

Run the app with ICED_BACKEND=tiny-skia under Xvfb, enable graphs in Settings, and confirm the Settings preview and the downloads page graphs both draw lines and fills. Compare with the default backend, which should look the same.

## Prevention

- When a canvas shows its text but none of its paths, check the renderer before debugging the geometry. Run once with ICED_BACKEND=tiny-skia and once with the default backend.
- Keep visual QA for canvas widgets on both backends, because tiny-skia is the fallback users without a GPU get.
