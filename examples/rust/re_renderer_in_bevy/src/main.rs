//! Draws `re_renderer` primitives inside a Bevy app, with correct occlusion against the
//! Bevy scene.
//!
//! Bevy and `re_renderer` both use wgpu, `Depth32Float` and reverse-z, so `re_renderer`
//! can render straight into Bevy's depth buffer. This example:
//! 1. Creates a `re_renderer::RenderContext` on Bevy's wgpu device & queue.
//! 2. After Bevy's main 3D passes, renders a point cloud with a `ViewBuilder` that uses
//!    Bevy's depth buffer as its external depth attachment, then composites the result
//!    onto Bevy's color target.
//!
//! The points pass straight through the spinning cube, the part inside the cube is hidden.
//!
//! Limitations, to keep it short: a single camera covering the whole window,
//! perspective projection only, and no MSAA.

#![expect(clippy::disallowed_methods)] // allow hardcoded colors

use bevy::{
    core_pipeline::{Core3d, Core3dSystems},
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        extract_component::{ExtractComponent, ExtractComponentPlugin},
        render_resource::{
            LoadOp, Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp,
            TextureUsages,
        },
        renderer::{
            CurrentView, RenderAdapter, RenderContext as BevyRenderContext, RenderDevice,
            RenderGraph, RenderGraphSystems, RenderQueue,
        },
        view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
    },
};
use parking_lot::Mutex;
use re_renderer::{
    BlendWithBackground, Color32, MsaaMode, PointCloudBuilder, RenderConfig, Rgba, Size,
    ViewBuilderId,
    view_builder::{ExternalDepthAttachment, Projection, TargetConfiguration, ViewBuilder},
};

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, ReRendererPlugin))
        .add_systems(Startup, setup_scene)
        .add_systems(Update, spin)
        .run();
}

// ---------------------------------------------------------------------------
// Main world: an ordinary Bevy scene.

/// Marks the camera that `re_renderer` draws on top of.
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
struct ReRendererCamera;

#[derive(Component)]
struct Spin;

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(8.0, 8.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.3, 0.5, 0.3))),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.8, 0.2, 0.2))),
        Transform::from_xyz(0.0, 0.5, 0.0),
        Spin,
    ));
    commands.spawn((
        PointLight {
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(4.0, 8.0, 4.0),
    ));
    commands.spawn((
        Camera3d {
            // `TEXTURE_BINDING` lets `re_renderer` read the depth for volume rendering.
            depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING)
                .into(),
            ..default()
        },
        // The depth buffer's sample count must match `re_renderer`'s MSAA mode.
        Msaa::Off,
        Transform::from_xyz(-2.5, 3.0, 5.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
        ReRendererCamera,
    ));
}

fn spin(time: Res<Time>, mut query: Query<&mut Transform, With<Spin>>) {
    for mut transform in &mut query {
        transform.rotate_y(time.delta_secs() * 0.5);
    }
}

// ---------------------------------------------------------------------------
// Render world: drive `re_renderer` from within Bevy's renderer.

struct ReRendererPlugin;

impl Plugin for ReRendererPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(ExtractComponentPlugin::<ReRendererCamera>::default());

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .add_systems(
                Render,
                (
                    create_render_context.run_if(not(resource_exists::<SharedRenderContext>)),
                    begin_frame.run_if(resource_exists::<SharedRenderContext>),
                )
                    .chain()
                    .in_set(RenderSystems::PrepareResources),
            )
            // Bevy runs the `Core3d` schedule once per camera, after its main passes have
            // filled the depth buffer.
            .add_systems(Core3d, draw.in_set(Core3dSystems::EarlyPostProcess))
            // Once per frame, after all cameras were drawn but before Bevy submits.
            .add_systems(
                RenderGraph,
                before_submit
                    .run_if(resource_exists::<SharedRenderContext>)
                    .after(RenderGraphSystems::Render)
                    .before(RenderGraphSystems::Submit),
            );
    }
}

#[derive(Resource)]
struct SharedRenderContext(Mutex<re_renderer::RenderContext>);

/// Creates the `re_renderer` context on Bevy's device, once the camera's color format is known.
fn create_render_context(
    mut commands: Commands,
    adapter: Res<RenderAdapter>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<&ExtractedView, With<ReRendererCamera>>,
) {
    let Some(view) = views.iter().next() else {
        return;
    };
    let ctx = re_renderer::RenderContext::new(
        &adapter,
        device.wgpu_device().clone(),
        (**queue).clone(),
        view.target_format,
        |_| RenderConfig {
            msaa_mode: MsaaMode::Off,
        },
    )
    .expect("failed to create re_renderer::RenderContext");
    commands.insert_resource(SharedRenderContext(Mutex::new(ctx)));
}

fn begin_frame(ctx: Res<SharedRenderContext>) {
    ctx.0.lock().begin_frame();
}

fn before_submit(ctx: Res<SharedRenderContext>) {
    ctx.0.lock().before_submit();
}

fn draw(
    ctx: Option<Res<SharedRenderContext>>,
    current_view: Res<CurrentView>,
    views: Query<(&ExtractedView, &ViewTarget, &ViewDepthStencilTexture), With<ReRendererCamera>>,
    mut bevy_ctx: BevyRenderContext,
) {
    let (Some(ctx), Ok((view, target, depth))) = (ctx, views.get(current_view.0)) else {
        return;
    };
    let ctx = ctx.0.lock();

    let mut view_builder = ViewBuilder::new_with_external_depth(
        &ctx,
        target_configuration(view, depth),
        ViewBuilderId::new(current_view.0.to_bits()),
        ExternalDepthAttachment {
            texture: (**depth.texture()).clone(),
            // Keep the depth written by Bevy's main passes.
            load_op: LoadOp::Load,
        },
    )
    .expect("failed to create ViewBuilder");
    view_builder
        .queue_draw(&ctx, point_cloud(&ctx))
        .expect("failed to queue point cloud");

    // Render into re_renderer's own color target...
    let command_buffer = view_builder
        .draw(&ctx, Rgba::TRANSPARENT)
        .expect("failed to draw view");
    bevy_ctx.add_command_buffer(command_buffer);

    // ...then blend that on top of Bevy's color target.
    let color = target.get_color_attachment();
    let mut pass = bevy_ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("re_renderer composite"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: color.view,
                resolve_target: color.resolve_target,
                depth_slice: color.depth_slice,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    view_builder.composite(&ctx, &mut pass);
}

/// Matches `re_renderer`'s camera to Bevy's.
fn target_configuration(
    view: &ExtractedView,
    depth: &ViewDepthStencilTexture,
) -> TargetConfiguration {
    // Bevy uses an infinite reverse-z perspective projection, recover its parameters.
    let clip_from_view = view.clip_from_view;
    let f = clip_from_view.y_axis.y; // 1 / tan(fov_y / 2)
    let (_, rotation, translation) = view
        .world_from_view
        .to_matrix()
        .inverse()
        .to_scale_rotation_translation();

    let size = depth.texture().size();
    TargetConfiguration {
        name: "re_renderer in bevy".into(),
        // Must match the size of the depth buffer.
        resolution_in_pixel: [size.width, size.height],
        // Both use a right-handed, y-up view space looking along -z.
        view_from_world: re_math::IsoTransform::from_rotation_translation(rotation, translation),
        projection_from_view: Projection::Perspective {
            vertical_fov: 2.0 * (1.0 / f).atan(),
            near_plane_distance: clip_from_view.w_axis.z,
            aspect_ratio: f / clip_from_view.x_axis.x,
        },
        blend_with_background: BlendWithBackground::AlphaToCoverage,
        ..Default::default()
    }
}

/// A line of points through the cube, blue to yellow.
fn point_cloud(ctx: &re_renderer::RenderContext) -> re_renderer::QueueableDrawData {
    const NUM_POINTS: usize = 41;
    let (positions, colors): (Vec<Vec3>, Vec<Color32>) = (0..NUM_POINTS)
        .map(|i| {
            let t = i as f32 / (NUM_POINTS - 1) as f32;
            let c = (255.0 * t) as u8;
            (
                Vec3::new(-3.0 + 6.0 * t, 0.5, 0.0),
                Color32::from_rgb(c, c, 255 - c),
            )
        })
        .unzip();
    let radii = vec![Size::new_scene_units(0.06); NUM_POINTS];

    let mut builder = PointCloudBuilder::new(ctx);
    builder
        .batch("points")
        .add_points_slow(&positions, &radii, &colors, &[]);
    builder
        .into_draw_data()
        .expect("failed to build point cloud")
        .into()
}
