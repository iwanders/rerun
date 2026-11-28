<!--[metadata]
title = "re_renderer in Bevy"
description = "Draw re_renderer primitives inside a Bevy app, sharing Bevy's depth buffer for correct occlusion."
tags = ["3D", "Bevy", "re_renderer"]
-->

Renders `re_renderer` primitives inside a [Bevy](https://bevy.org) app, with correct occlusion
against the Bevy scene.

Bevy and `re_renderer` both use wgpu, `Depth32Float` and reverse-z, so `re_renderer` can render
straight into Bevy's depth buffer using `ViewBuilder::new_with_external_depth`. After Bevy's main
3D passes, a point cloud is drawn with Bevy's depth buffer as the external depth attachment and
composited onto Bevy's color target. The points pass through a spinning cube, the part inside the
cube is hidden.

This is a standalone crate, excluded from the rerun workspace so that Bevy isn't pulled into it.

```sh
cd examples/rust/re_renderer_in_bevy
cargo run --release
```
