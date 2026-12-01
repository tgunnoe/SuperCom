//! The GPU side: a renderer that draws a terrain mesh and a water plane, then
//! models placed as lit and flat instances, for a camera into any texture
//! view of one format.

use crate::terrain::VERTEX_BYTES;
use crate::{
    Blend, Camera, Error, Filtering, INSTANCE_BYTES, Instance as Placed, Layer, Model,
    ModelTextures, SAMPLED_TEXTURES, Style, TerrainMesh, TerrainTextures, TextureLevel, WaterPlane,
    check_instances, check_model, check_model_textures, check_textures, coordinates_fit, grid_fits,
    grid_vertex_count, instances_fit, model_fits, model_shader, shader, textured_model_shader,
    textured_shader,
};
use std::num::NonZeroU64;
use wgpu::{
    Adapter, AddressMode, Backend, Backends, BindGroup, BindGroupDescriptor, BindGroupEntry,
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, Buffer,
    BufferBindingType, BufferDescriptor, BufferUsages, ColorTargetState, ColorWrites,
    CommandEncoderDescriptor, CompareFunction, DepthStencilState, Device, DeviceDescriptor,
    ErrorFilter, Extent3d, Face, Features, FilterMode, FragmentState, FrontFace, IndexFormat,
    Instance, InstanceDescriptor, Limits, LoadOp, MipmapFilterMode, MultisampleState, Operations,
    Origin3d, PipelineLayout, PipelineLayoutDescriptor, PrimitiveState, PrimitiveTopology, Queue,
    RenderPassColorAttachment, RenderPassDepthStencilAttachment, RenderPassDescriptor,
    RenderPipeline, RenderPipelineDescriptor, RequestAdapterOptions, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, ShaderStages, StoreOp, Surface,
    SurfaceTarget, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect, TextureDescriptor,
    TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension, VertexAttribute, VertexBufferLayout, VertexFormat,
    VertexState, VertexStepMode,
};

/// The depth target's format.
const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Floats in the uniform: the 4 by 4 view-projection matrix, then the
/// lowest and highest terrain elevation and two zeros.
const UNIFORM_FLOATS: usize = 20;

const VERTEX_ATTRIBUTES: [VertexAttribute; 2] = [
    VertexAttribute {
        format: VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    VertexAttribute {
        format: VertexFormat::Float32x3,
        offset: 12,
        shader_location: 1,
    },
];

/// The instance buffer's attributes: the transform's four columns, then the
/// colour, then the dimming factor. Locations 0 and 1 belong to the vertex
/// buffer, and 7 to a textured model's coordinates; the lit and flat module
/// does not read the factor.
const INSTANCE_ATTRIBUTES: [VertexAttribute; 6] = [
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 0,
        shader_location: 2,
    },
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 16,
        shader_location: 3,
    },
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 32,
        shader_location: 4,
    },
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 48,
        shader_location: 5,
    },
    VertexAttribute {
        format: VertexFormat::Float32x3,
        offset: 64,
        shader_location: 6,
    },
    VertexAttribute {
        format: VertexFormat::Float32,
        offset: 76,
        shader_location: 8,
    },
];

/// Runs `make` with a validation and an out-of-memory error scope open and
/// returns what it made, or the first error either scope captured. The
/// device's default handler panics on an uncaptured error, so every call that
/// creates a resource or records work goes through here.
fn scoped<T>(device: &Device, during: &'static str, make: impl FnOnce() -> T) -> Result<T, Error> {
    let memory = device.push_error_scope(ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let output = make();
    let (invalid, exhausted) =
        pollster::block_on(async { (validation.pop().await, memory.pop().await) });
    match invalid.or(exhausted) {
        Some(error) => Err(Error::Gpu {
            during,
            reason: error.to_string(),
        }),
        None => Ok(output),
    }
}

/// One uploaded mesh.
#[derive(Debug)]
struct GpuMesh {
    vertices: Buffer,
    indices: Buffer,
    index_count: u32,
}

/// One uploaded model: its mesh, its coordinate buffer when it holds pairs,
/// and the bind group of its two textures once it is given them.
#[derive(Debug)]
struct GpuModel {
    mesh: GpuMesh,
    coordinates: Option<Buffer>,
    textures: Option<BindGroup>,
}

/// The coordinate buffer's attribute: the model's pair, at the location the
/// textured module reads it from.
const COORDINATE_ATTRIBUTES: [VertexAttribute; 1] = [VertexAttribute {
    format: VertexFormat::Float32x2,
    offset: 0,
    shader_location: 7,
}];

/// What [`Renderer::upload`] left on the device.
#[derive(Debug)]
struct Scene {
    terrain: GpuMesh,
    water: Option<GpuMesh>,
    range: [f32; 2],
    extent: [f32; 2],
}

/// Floats in the textured terrain's uniform: the map's extent, then the ten
/// layers' scales and the ten layers' named flags, each in three vectors of
/// four.
const TEXTURED_FLOATS: usize = 28;

/// The textured pipeline and the layout of its bind group, made when the
/// first set of textures is accepted.
#[derive(Clone, Debug)]
struct TexturedPipeline {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
}

/// What [`Renderer::set_terrain_textures`] left on the device: the bind
/// group holding the twelve textures, the two samplers, and the uniform
/// whose first two floats are the map's extent, written at each draw.
#[derive(Debug)]
struct GpuTextures {
    bind_group: BindGroup,
    uniform: Buffer,
}

/// A run of consecutive instances of one style that share a model, drawn by
/// one call.
#[derive(Clone, Copy, Debug)]
struct Run {
    model: usize,
    style: Style,
    first: u32,
    count: u32,
}

/// What [`Renderer::set_instances`] left on the device: the buffer holds the
/// lit instances in list order, then the flat ones in list order.
#[derive(Debug)]
struct GpuInstances {
    buffer: Buffer,
    runs: Vec<Run>,
}

/// The depth target for one size.
#[derive(Debug)]
struct DepthTarget {
    size: (u32, u32),
    view: TextureView,
}

/// The renderer: one device and queue, built for one target format.
#[derive(Debug)]
pub struct Renderer {
    device: Device,
    queue: Queue,
    adapter_name: String,
    backend: Backend,
    format: TextureFormat,
    terrain_pipeline: RenderPipeline,
    water_pipeline: RenderPipeline,
    lit_pipeline: RenderPipeline,
    flat_pipeline: RenderPipeline,
    uniform: Buffer,
    bind_group: BindGroup,
    frame_layout: BindGroupLayout,
    textured: Option<TexturedPipeline>,
    textured_models: Option<TexturedPipeline>,
    terrain_textures: Option<GpuTextures>,
    depth: Option<DepthTarget>,
    scene: Option<Scene>,
    models: Vec<GpuModel>,
    instances: Option<GpuInstances>,
}

/// A renderer built for a surface, with the surface and the format chosen
/// from its capabilities.
#[derive(Debug)]
pub struct SurfaceRenderer {
    /// The renderer, whose device the caller configures `surface` with.
    pub renderer: Renderer,
    /// The surface created from the caller's target.
    pub surface: Surface<'static>,
    /// The surface format the renderer draws in: an sRGB format when the
    /// surface offers one.
    pub format: TextureFormat,
}

/// The format the renderer draws in for a surface that offers `offered`, in
/// the surface's order: the first sRGB format when there is one, otherwise
/// the first format.
///
/// # Errors
/// [`Error::Surface`] when the surface offers no format.
pub fn surface_format(offered: &[TextureFormat]) -> Result<TextureFormat, Error> {
    offered
        .iter()
        .copied()
        .find(TextureFormat::is_srgb)
        .or_else(|| offered.first().copied())
        .ok_or_else(|| Error::Surface {
            reason: "the surface offers no texture format".to_owned(),
        })
}

async fn open(
    instance: &Instance,
    compatible: Option<&Surface<'_>>,
) -> Result<(Adapter, Device, Queue), Error> {
    let options = RequestAdapterOptions {
        compatible_surface: compatible,
        ..RequestAdapterOptions::default()
    };
    let adapter = instance
        .request_adapter(&options)
        .await
        .map_err(|error| Error::NoAdapter {
            reason: error.to_string(),
        })?;
    let descriptor = DeviceDescriptor {
        label: Some("supercom-render"),
        required_features: Features::empty(),
        required_limits: Limits::default().or_worse_values_from(&adapter.limits()),
        ..DeviceDescriptor::default()
    };
    let (device, queue) =
        adapter
            .request_device(&descriptor)
            .await
            .map_err(|error| Error::DeviceRequest {
                reason: error.to_string(),
            })?;
    Ok((adapter, device, queue))
}

impl Renderer {
    fn from_parts(
        adapter: &Adapter,
        device: Device,
        queue: Queue,
        format: TextureFormat,
    ) -> Result<Self, Error> {
        let info = adapter.get_info();
        let made = scoped(&device, "pipeline creation", || pipelines(&device, format))?;
        Ok(Self {
            device,
            queue,
            adapter_name: info.name,
            backend: info.backend,
            format,
            terrain_pipeline: made.terrain,
            water_pipeline: made.water,
            lit_pipeline: made.lit,
            flat_pipeline: made.flat,
            uniform: made.uniform,
            bind_group: made.bind_group,
            frame_layout: made.frame_layout,
            textured: None,
            textured_models: None,
            terrain_textures: None,
            depth: None,
            scene: None,
            models: Vec::new(),
            instances: None,
        })
    }

    /// A renderer for `format` on any adapter, without a surface.
    ///
    /// # Errors
    /// As [`Renderer::with_backends`].
    pub fn new(format: TextureFormat) -> Result<Self, Error> {
        Self::with_backends(Backends::all(), format)
    }

    /// A renderer for `format` on an adapter among `backends`.
    ///
    /// # Errors
    /// [`Error::NoAdapter`] when no adapter exists among `backends`,
    /// [`Error::DeviceRequest`] when the adapter refuses the device, and
    /// [`Error::Gpu`] when wgpu reports an error while creating the
    /// pipelines.
    pub fn with_backends(backends: Backends, format: TextureFormat) -> Result<Self, Error> {
        let mut descriptor = InstanceDescriptor::new_without_display_handle();
        descriptor.backends = backends;
        let instance = Instance::new(descriptor);
        let (adapter, device, queue) = pollster::block_on(open(&instance, None))?;
        Self::from_parts(&adapter, device, queue, format)
    }

    /// A renderer for a window's surface: creates the surface from
    /// `target`, requests an adapter compatible with it, and picks the
    /// surface's format, preferring an sRGB one. `display` is wgpu's display
    /// handle, which GLES needs to present.
    ///
    /// # Errors
    /// [`Error::Surface`] when the surface cannot be created or offers no
    /// format, [`Error::NoAdapter`] when no adapter is compatible with it,
    /// [`Error::DeviceRequest`] when the adapter refuses the device, and
    /// [`Error::Gpu`] when wgpu reports an error while creating the
    /// pipelines.
    pub fn for_surface(
        target: impl Into<SurfaceTarget<'static>>,
        display: Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>,
    ) -> Result<SurfaceRenderer, Error> {
        let descriptor = match display {
            Some(handle) => InstanceDescriptor::new_with_display_handle(handle),
            None => InstanceDescriptor::new_without_display_handle(),
        };
        let instance = Instance::new(descriptor);
        let surface = instance
            .create_surface(target)
            .map_err(|error| Error::Surface {
                reason: error.to_string(),
            })?;
        let (adapter, device, queue) = pollster::block_on(open(&instance, Some(&surface)))?;
        let format = surface_format(&surface.get_capabilities(&adapter).formats)?;
        let renderer = Self::from_parts(&adapter, device, queue, format)?;
        Ok(SurfaceRenderer {
            renderer,
            surface,
            format,
        })
    }

    /// Runs `make`, a caller's wgpu calls, inside the renderer's validation
    /// and out-of-memory error scopes, so an error they raise comes back as
    /// a value and never reaches the device's default handler, which panics.
    ///
    /// # Errors
    /// [`Error::Gpu`], naming `during`, for the first error either scope
    /// captured.
    pub fn guarded<T>(&self, during: &'static str, make: impl FnOnce() -> T) -> Result<T, Error> {
        scoped(&self.device, during, make)
    }

    /// The device; a caller configures its surface with this one.
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// The queue that submits the renderer's work.
    #[must_use]
    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    /// The format of the views [`Renderer::draw`] accepts.
    #[must_use]
    pub fn format(&self) -> TextureFormat {
        self.format
    }

    /// The adapter's name.
    #[must_use]
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// The adapter's backend.
    #[must_use]
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Runs the fit check against the device's buffer limit, then uploads
    /// `mesh` and `water` for the draws that follow. An upload that is
    /// refused or fails leaves the scene uploaded before it, still drawn.
    ///
    /// # Errors
    /// [`Error::GridTooLarge`] when the mesh's grid exceeds the device's
    /// maximum buffer size, [`Error::InconsistentMesh`] when its buffers do
    /// not match its cell counts, and [`Error::Gpu`] when wgpu reports an
    /// error while creating the buffers.
    pub fn upload(&mut self, mesh: &TerrainMesh, water: Option<&WaterPlane>) -> Result<(), Error> {
        grid_fits(
            mesh.columns,
            mesh.rows,
            self.device.limits().max_buffer_size,
        )?;
        let vertex_count = grid_vertex_count(mesh.columns, mesh.rows)?;
        let cells = u64::from(mesh.columns) * u64::from(mesh.rows);
        let consistent = u64::try_from(mesh.positions.len()) == Ok(u64::from(vertex_count))
            && mesh.normals.len() == mesh.positions.len()
            && u64::try_from(mesh.indices.len()) == Ok(cells * 6);
        if !consistent {
            return Err(Error::InconsistentMesh);
        }
        let vertices: Vec<f32> = mesh
            .positions
            .iter()
            .zip(&mesh.normals)
            .flat_map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2]])
            .collect();
        let plane = water.map(|plane| {
            let vertices: Vec<f32> = plane
                .corners
                .iter()
                .flat_map(|c| [c[0], c[1], c[2], 0.0, 1.0, 0.0])
                .collect();
            (vertices, [0, 1, 2, 0, 2, 3])
        });
        let scene = scoped(&self.device, "mesh upload", || Scene {
            terrain: self.mesh_buffers("terrain", &vertices, &mesh.indices),
            water: plane
                .as_ref()
                .map(|(vertices, indices)| self.mesh_buffers("water", vertices, indices)),
            range: [mesh.lowest, mesh.highest],
            extent: [mesh.width, mesh.height],
        })?;
        self.scene = Some(scene);
        Ok(())
    }

    /// Checks every model of `models` and the fit of its buffers against the
    /// device's buffer limit, then uploads the set, which replaces the one
    /// before it, with every model's textures, and empties the instance list. A set that is refused or
    /// fails leaves the set and the list as they were.
    ///
    /// # Errors
    /// [`Error::EmptyModel`], [`Error::ModelNormalCount`],
    /// [`Error::ModelIndexCount`], [`Error::ModelIndexRange`],
    /// [`Error::ModelNonFinite`], [`Error::ModelShortNormal`] (a normal
    /// whose squared length is below 1e-12), [`Error::ModelCoordinateCount`],
    /// or [`Error::ModelCoordinateNonFinite`] for the first malformed model,
    /// [`Error::ModelTooLarge`] or [`Error::ModelCoordinatesTooLarge`] when a
    /// model's buffer exceeds the device's maximum buffer size, and [`Error::Gpu`] when wgpu reports an error
    /// while creating the buffers.
    pub fn upload_models(&mut self, models: &[Model]) -> Result<(), Error> {
        let limit = self.device.limits().max_buffer_size;
        for (at, model) in models.iter().enumerate() {
            check_model(at, model)?;
            model_fits(model.positions.len(), model.indices.len(), limit)?;
            coordinates_fit(model.coordinates.len(), limit)?;
        }
        let set = scoped(&self.device, "model upload", || {
            models
                .iter()
                .map(|model| {
                    let vertices: Vec<f32> = model
                        .positions
                        .iter()
                        .zip(&model.normals)
                        .flat_map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2]])
                        .collect();
                    GpuModel {
                        mesh: self.mesh_buffers("model", &vertices, &model.indices),
                        coordinates: (!model.coordinates.is_empty()).then(|| {
                            let pairs: Vec<f32> =
                                model.coordinates.iter().flatten().copied().collect();
                            self.vertex_buffer("model coordinates", bytemuck::cast_slice(&pairs))
                        }),
                        textures: None,
                    }
                })
                .collect::<Vec<_>>()
        })?;
        self.models = set;
        self.instances = None;
        Ok(())
    }

    /// Checks `instances` against the uploaded set and the device's buffer
    /// limit, then stores them for the draws that follow, replacing the
    /// list before them; an empty list is valid and empties it. A list that
    /// is refused or fails leaves the list as it was.
    ///
    /// # Errors
    /// [`Error::InstancesTooLarge`] when the list's buffer exceeds the
    /// device's maximum buffer size, [`Error::InstanceModel`],
    /// [`Error::InstanceTransform`], or [`Error::InstanceColor`] for the
    /// first offending instance, and [`Error::Gpu`] when wgpu reports an
    /// error while creating the buffer.
    pub fn set_instances(&mut self, instances: &[Placed]) -> Result<(), Error> {
        instances_fit(instances.len(), self.device.limits().max_buffer_size)?;
        check_instances(instances, self.models.len())?;
        let mut ordered: Vec<&Placed> = Vec::with_capacity(instances.len());
        for style in [Style::Lit, Style::Flat] {
            ordered.extend(instances.iter().filter(|i| i.style == style));
        }
        let mut runs: Vec<Run> = Vec::new();
        for (at, instance) in ordered.iter().enumerate() {
            let at = u32::try_from(at).unwrap_or(u32::MAX);
            match runs.last_mut() {
                Some(run) if run.model == instance.model && run.style == instance.style => {
                    run.count += 1;
                }
                _ => runs.push(Run {
                    model: instance.model,
                    style: instance.style,
                    first: at,
                    count: 1,
                }),
            }
        }
        if ordered.is_empty() {
            self.instances = None;
            return Ok(());
        }
        let floats: Vec<f32> = ordered
            .iter()
            .flat_map(|i| {
                i.transform
                    .iter()
                    .flatten()
                    .chain(i.color.iter())
                    .chain(std::iter::once(&i.dimming))
                    .copied()
                    .collect::<Vec<f32>>()
            })
            .collect();
        let bytes: &[u8] = bytemuck::cast_slice(&floats);
        let buffer = scoped(&self.device, "instance upload", || {
            let buffer = self.device.create_buffer(&BufferDescriptor {
                label: Some("instances"),
                size: bytes.len() as u64,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.queue.write_buffer(&buffer, 0, bytes);
            buffer
        })?;
        self.instances = Some(GpuInstances { buffer, runs });
        Ok(())
    }

    /// Checks `textures` against the device and, when they pass, keeps them
    /// for the draws that follow: the terrain is then drawn textured, through
    /// the third shader module, in place of the height ramp. A refused or
    /// failed set leaves the textures as they were, and so does the terrain's
    /// upload.
    ///
    /// # Errors
    /// [`Error::TextureBinding`] when the pass binds more sampled textures
    /// than the device allows a shader stage, [`Error::Texture`] for the
    /// first texture that no device could hold or that is malformed (see
    /// [`check_textures`]), both before anything is created, and
    /// [`Error::Gpu`] when wgpu reports an error while creating the
    /// textures, the samplers, the bind group, or the pipeline.
    pub fn set_terrain_textures(&mut self, textures: &TerrainTextures) -> Result<(), Error> {
        let limits = self.device.limits();
        check_textures(
            textures,
            limits.max_texture_dimension_2d,
            limits.max_sampled_textures_per_shader_stage,
        )?;
        let pipeline = match &self.textured {
            Some(made) => made.clone(),
            None => scoped(&self.device, "textured terrain pipeline", || {
                textured_pipeline(&self.device, &self.frame_layout, self.format)
            })?,
        };
        let gpu = scoped(&self.device, "terrain textures", || {
            terrain_textures(&self.device, &self.queue, &pipeline.layout, textures)
        })?;
        self.textured = Some(pipeline);
        self.terrain_textures = Some(gpu);
        Ok(())
    }

    /// Gives the model of index `model` of the uploaded set its colour
    /// texture and its second texture: a lit instance of the model is then
    /// drawn through the fourth shader module. A refused or failed pair
    /// leaves the model's textures as they were, and a new set drops them.
    ///
    /// # Errors
    /// [`Error::ModelTextureIndex`], [`Error::ModelWithoutCoordinates`],
    /// [`Error::TextureBinding`], then [`Error::Texture`] for the first level
    /// fault of either texture (see [`check_model_textures`]), all before
    /// anything is created, and [`Error::Gpu`] when wgpu reports an error
    /// while creating the textures, the sampler, the bind group, or the
    /// pipeline.
    pub fn set_model_textures(
        &mut self,
        model: usize,
        textures: &ModelTextures,
    ) -> Result<(), Error> {
        let limits = self.device.limits();
        check_model_textures(
            model,
            self.models.len(),
            self.models
                .get(model)
                .is_some_and(|held| held.coordinates.is_some()),
            textures,
            limits.max_texture_dimension_2d,
            limits.max_sampled_textures_per_shader_stage,
        )?;
        let pipeline = match &self.textured_models {
            Some(made) => made.clone(),
            None => scoped(&self.device, "textured model pipeline", || {
                textured_model_pipeline(&self.device, &self.frame_layout, self.format)
            })?,
        };
        let group = scoped(&self.device, "model textures", || {
            model_texture_group(&self.device, &self.queue, &pipeline.layout, textures)
        })?;
        self.textured_models = Some(pipeline);
        if let Some(held) = self.models.get_mut(model) {
            held.textures = Some(group);
        }
        Ok(())
    }

    /// Whether the model of index `model` of the uploaded set has textures.
    #[must_use]
    pub fn model_textured(&self, model: usize) -> bool {
        self.models
            .get(model)
            .is_some_and(|held| held.textures.is_some())
    }

    /// Drops the terrain's textures: the terrain is drawn by the height ramp
    /// again.
    pub fn clear_terrain_textures(&mut self) {
        self.terrain_textures = None;
    }

    /// Whether the terrain is drawn textured.
    #[must_use]
    pub fn terrain_textured(&self) -> bool {
        self.terrain_textures.is_some()
    }

    fn buffer(&self, label: &'static str, usage: BufferUsages, bytes: &[u8]) -> Buffer {
        let buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage: usage | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, bytes);
        buffer
    }

    fn vertex_buffer(&self, label: &'static str, bytes: &[u8]) -> Buffer {
        self.buffer(label, BufferUsages::VERTEX, bytes)
    }

    fn mesh_buffers(&self, label: &'static str, vertices: &[f32], indices: &[u32]) -> GpuMesh {
        GpuMesh {
            vertices: self.vertex_buffer(label, bytemuck::cast_slice(vertices)),
            indices: self.buffer(label, BufferUsages::INDEX, bytemuck::cast_slice(indices)),
            index_count: u32::try_from(indices.len()).unwrap_or(u32::MAX),
        }
    }

    /// Draws one frame for `camera` into `view`, the only draw path: the
    /// camera's view-projection matrix is used as given. `view` must be a
    /// view of a texture of the renderer's format and of `size`.
    ///
    /// # Errors
    /// [`Error::ZeroTarget`] when `size` has a zero dimension,
    /// [`Error::NothingUploaded`] before the first upload, and
    /// [`Error::Gpu`] when wgpu reports an error while recording or
    /// submitting the frame.
    pub fn draw(
        &mut self,
        camera: &Camera,
        view: &TextureView,
        size: (u32, u32),
    ) -> Result<(), Error> {
        if size.0 == 0 || size.1 == 0 {
            return Err(Error::ZeroTarget {
                width: size.0,
                height: size.1,
            });
        }
        let Some(scene) = &self.scene else {
            return Err(Error::NothingUploaded);
        };
        let stale = self.depth.as_ref().is_none_or(|depth| depth.size != size);
        let device = &self.device;
        let new_depth = if stale {
            Some(scoped(device, "depth target creation", || {
                depth_target(device, size)
            })?)
        } else {
            None
        };
        if let Some(depth) = new_depth {
            self.depth = Some(depth);
        }
        let Some(depth) = &self.depth else {
            return Err(Error::NothingUploaded);
        };
        let mut uniform = [0.0_f32; UNIFORM_FLOATS];
        for (slot, value) in uniform
            .iter_mut()
            .zip(camera.view_projection().iter().flatten())
        {
            *slot = *value;
        }
        uniform[16] = scene.range[0];
        uniform[17] = scene.range[1];
        scoped(device, "frame submission", || {
            self.queue
                .write_buffer(&self.uniform, 0, bytemuck::cast_slice(&uniform));
            if let Some(textures) = &self.terrain_textures {
                self.queue
                    .write_buffer(&textures.uniform, 0, bytemuck::cast_slice(&scene.extent));
            }
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
            let [r, g, b] = shader::CLEAR_COLOR.map(f64::from);
            {
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &depth.view,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(1.0),
                            store: StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..RenderPassDescriptor::default()
                });
                pass.set_bind_group(0, &self.bind_group, &[]);
                match (&self.textured, &self.terrain_textures) {
                    (Some(made), Some(textures)) => {
                        pass.set_pipeline(&made.pipeline);
                        pass.set_bind_group(1, &textures.bind_group, &[]);
                    }
                    _ => pass.set_pipeline(&self.terrain_pipeline),
                }
                draw_mesh(&mut pass, &scene.terrain);
                if let Some(water) = &scene.water {
                    pass.set_pipeline(&self.water_pipeline);
                    draw_mesh(&mut pass, water);
                }
                if let Some(list) = &self.instances {
                    let pipelines = ModelPipelines {
                        lit: &self.lit_pipeline,
                        textured: self.textured_models.as_ref(),
                        flat: &self.flat_pipeline,
                    };
                    draw_instances(&mut pass, list, &self.models, &pipelines);
                }
            }
            self.queue.submit([encoder.finish()]);
        })
    }
}

/// The pipelines the instances are drawn through.
struct ModelPipelines<'a> {
    lit: &'a RenderPipeline,
    textured: Option<&'a TexturedPipeline>,
    flat: &'a RenderPipeline,
}

/// Draws the instance list in the order of the draw: the lit instances of
/// models without textures, those of models with them, then the flat ones.
fn draw_instances(
    pass: &mut wgpu::RenderPass<'_>,
    list: &GpuInstances,
    models: &[GpuModel],
    pipelines: &ModelPipelines<'_>,
) {
    let runs = |style, textured| runs_of(list, models, style, textured);
    pass.set_pipeline(pipelines.lit);
    pass.set_vertex_buffer(1, list.buffer.slice(..));
    for (run, model) in runs(Style::Lit, false) {
        draw_run(pass, run, &model.mesh);
    }
    if let Some(made) = pipelines.textured {
        pass.set_pipeline(&made.pipeline);
        pass.set_vertex_buffer(1, list.buffer.slice(..));
        for (run, model) in runs(Style::Lit, true) {
            if let (Some(group), Some(coordinates)) = (&model.textures, &model.coordinates) {
                pass.set_bind_group(1, group, &[]);
                pass.set_vertex_buffer(2, coordinates.slice(..));
                draw_run(pass, run, &model.mesh);
            }
        }
    }
    pass.set_pipeline(pipelines.flat);
    pass.set_vertex_buffer(1, list.buffer.slice(..));
    for (run, model) in runs(Style::Flat, false).chain(runs(Style::Flat, true)) {
        draw_run(pass, run, &model.mesh);
    }
}

/// The runs of `list` of one style whose models do, or do not, have
/// textures, each with its model.
fn runs_of<'a>(
    list: &'a GpuInstances,
    models: &'a [GpuModel],
    style: Style,
    textured: bool,
) -> impl Iterator<Item = (&'a Run, &'a GpuModel)> {
    list.runs
        .iter()
        .filter(move |run| run.style == style)
        .filter_map(move |run| {
            let model = models.get(run.model)?;
            (model.textures.is_some() == textured).then_some((run, model))
        })
}

fn draw_run(pass: &mut wgpu::RenderPass<'_>, run: &Run, mesh: &GpuMesh) {
    pass.set_vertex_buffer(0, mesh.vertices.slice(..));
    pass.set_index_buffer(mesh.indices.slice(..), IndexFormat::Uint32);
    pass.draw_indexed(0..mesh.index_count, 0, run.first..run.first + run.count);
}

fn draw_mesh(pass: &mut wgpu::RenderPass<'_>, mesh: &GpuMesh) {
    pass.set_vertex_buffer(0, mesh.vertices.slice(..));
    pass.set_index_buffer(mesh.indices.slice(..), IndexFormat::Uint32);
    pass.draw_indexed(0..mesh.index_count, 0, 0..1);
}

fn depth_target(device: &Device, size: (u32, u32)) -> DepthTarget {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("depth"),
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    DepthTarget {
        size,
        view: texture.create_view(&TextureViewDescriptor::default()),
    }
}

/// The four pipelines, their uniform buffer, and the bind group that binds
/// it.
struct Pipelines {
    terrain: RenderPipeline,
    water: RenderPipeline,
    lit: RenderPipeline,
    flat: RenderPipeline,
    uniform: Buffer,
    bind_group: BindGroup,
    frame_layout: BindGroupLayout,
}

/// How one pipeline differs from the others: its shader entry points, its
/// vertex buffers, and the face culling and depth state.
struct Variant<'a> {
    label: &'static str,
    module: &'a wgpu::ShaderModule,
    vertex: &'static str,
    fragment: &'static str,
    buffers: &'a [Option<VertexBufferLayout<'a>>],
    cull: Option<Face>,
    depth_write: bool,
    depth_compare: CompareFunction,
}

/// The frame uniform buffer, the bind group layout that exposes it to both
/// stages, and the bind group that binds it.
fn frame_binding(device: &Device) -> (Buffer, BindGroupLayout, BindGroup) {
    let uniform_bytes = (UNIFORM_FLOATS * 4) as u64;
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("frame uniform"),
        size: uniform_bytes,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("frame"),
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(uniform_bytes),
            },
            count: None,
        }],
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("frame"),
        layout: &group_layout,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }],
    });
    (uniform, group_layout, bind_group)
}

fn build_pipeline(
    device: &Device,
    layout: &PipelineLayout,
    format: TextureFormat,
    variant: &Variant<'_>,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(variant.label),
        layout: Some(layout),
        vertex: VertexState {
            module: variant.module,
            entry_point: Some(variant.vertex),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: variant.buffers,
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            front_face: FrontFace::Ccw,
            cull_mode: variant.cull,
            ..PrimitiveState::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(variant.depth_write),
            depth_compare: Some(variant.depth_compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: variant.module,
            entry_point: Some(variant.fragment),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn pipelines(device: &Device, format: TextureFormat) -> Pipelines {
    let (uniform, group_layout, bind_group) = frame_binding(device);
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("first light"),
        bind_group_layouts: &[Some(&group_layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("first light"),
        source: ShaderSource::Wgsl(shader::shader_source().into()),
    });
    let model_module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("models"),
        source: ShaderSource::Wgsl(model_shader::model_shader_source().into()),
    });
    let vertex_layout = VertexBufferLayout {
        array_stride: VERTEX_BYTES,
        step_mode: VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRIBUTES,
    };
    let terrain_buffers = [Some(vertex_layout.clone())];
    let model_buffers = [
        Some(vertex_layout),
        Some(VertexBufferLayout {
            array_stride: INSTANCE_BYTES,
            step_mode: VertexStepMode::Instance,
            attributes: &INSTANCE_ATTRIBUTES,
        }),
    ];
    let build = |variant: &Variant<'_>| build_pipeline(device, &layout, format, variant);
    let solid = |label, vertex, fragment| Variant {
        label,
        module: &module,
        vertex,
        fragment,
        buffers: &terrain_buffers,
        cull: Some(Face::Back),
        depth_write: true,
        depth_compare: CompareFunction::Less,
    };
    let model = |label, vertex, fragment, lit: bool| Variant {
        label,
        module: &model_module,
        vertex,
        fragment,
        buffers: &model_buffers,
        cull: lit.then_some(Face::Back),
        depth_write: lit,
        depth_compare: if lit {
            CompareFunction::Less
        } else {
            CompareFunction::Always
        },
    };
    Pipelines {
        terrain: build(&solid("terrain", "vs_terrain", "fs_terrain")),
        water: build(&solid("water", "vs_water", "fs_water")),
        lit: build(&model("lit models", "vs_lit", "fs_lit", true)),
        flat: build(&model("flat models", "vs_flat", "fs_flat", false)),
        uniform,
        bind_group,
        frame_layout: group_layout,
    }
}

/// The textured terrain's pipeline: the third module, the frame's group and
/// the textures' group, and the terrain's own vertex layout and state.
fn textured_pipeline(
    device: &Device,
    frame_layout: &BindGroupLayout,
    format: TextureFormat,
) -> TexturedPipeline {
    let uniform_bytes = (TEXTURED_FLOATS * 4) as u64;
    let texture_entry = |binding: u32| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let sampler_entry = |binding: u32| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Sampler(SamplerBindingType::Filtering),
        count: None,
    };
    let mut entries = vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(uniform_bytes),
            },
            count: None,
        },
        sampler_entry(1),
        sampler_entry(2),
    ];
    entries.extend((3..3 + SAMPLED_TEXTURES).map(texture_entry));
    let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("textured terrain"),
        entries: &entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("textured terrain"),
        bind_group_layouts: &[Some(frame_layout), Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("textured terrain"),
        source: ShaderSource::Wgsl(textured_shader::textured_shader_source().into()),
    });
    let buffers = [Some(VertexBufferLayout {
        array_stride: VERTEX_BYTES,
        step_mode: VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRIBUTES,
    })];
    let pipeline = build_pipeline(
        device,
        &pipeline_layout,
        format,
        &Variant {
            label: "textured terrain",
            module: &module,
            vertex: "vs_textured",
            fragment: "fs_textured",
            buffers: &buffers,
            cull: Some(Face::Back),
            depth_write: true,
            depth_compare: CompareFunction::Less,
        },
    );
    TexturedPipeline { pipeline, layout }
}

/// One texture of `levels`, stored bytes in a format that applies no
/// conversion on lookup, each level written to its own mip.
fn level_texture(
    device: &Device,
    queue: &Queue,
    label: &'static str,
    levels: &[TextureLevel],
) -> wgpu::Texture {
    let (width, height) = levels
        .first()
        .map_or((1, 1), |level| (level.width, level.height));
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: u32::try_from(levels.len()).unwrap_or(1),
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (mip, level) in levels.iter().enumerate() {
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: u32::try_from(mip).unwrap_or(0),
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &level.rgba,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(level.width * 4),
                rows_per_image: Some(level.height),
            },
            Extent3d {
                width: level.width,
                height: level.height,
                depth_or_array_layers: 1,
            },
        );
    }
    texture
}

fn sampler(
    device: &Device,
    label: &'static str,
    filtering: Filtering,
    address: AddressMode,
) -> Sampler {
    let filter = match filtering {
        Filtering::Nearest => FilterMode::Nearest,
        Filtering::Linear => FilterMode::Linear,
    };
    device.create_sampler(&SamplerDescriptor {
        label: Some(label),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: match filtering {
            Filtering::Nearest => MipmapFilterMode::Nearest,
            Filtering::Linear => MipmapFilterMode::Linear,
        },
        ..SamplerDescriptor::default()
    })
}

/// The terrain's uniform past its extent: the ten layers' scales (1 where a
/// slot is unnamed) and the flags that weigh a slot at all, 0 for an unnamed
/// slot and for slots 5 to 8 under the first program.
fn textured_params(textures: &TerrainTextures) -> [f32; TEXTURED_FLOATS] {
    let mut floats = [0.0_f32; TEXTURED_FLOATS];
    let layers: [Option<&Layer>; 10] = std::array::from_fn(|slot| match slot {
        0 => Some(&textures.base),
        9 => Some(&textures.top),
        _ => textures.layers[slot - 1].as_ref(),
    });
    for (slot, layer) in layers.iter().enumerate() {
        let used = slot == 0 || slot == 9 || slot <= 4 || textures.blend == Blend::Eight;
        floats[4 + slot] = layer.map_or(1.0, |layer| layer.scale);
        floats[16 + slot] = if layer.is_some() && used { 1.0 } else { 0.0 };
    }
    floats
}

/// The twelve textures, the two samplers, and the uniform, bound in one
/// group. An unnamed layer and an unread mask are bound to a one-texel
/// stand-in that the shader weighs by zero.
fn terrain_textures(
    device: &Device,
    queue: &Queue,
    layout: &BindGroupLayout,
    textures: &TerrainTextures,
) -> GpuTextures {
    let stand_in = [TextureLevel {
        width: 1,
        height: 1,
        rgba: vec![255; 4],
    }];
    let layer_levels = |slot: usize| -> &[TextureLevel] {
        match slot {
            0 => &textures.base.levels,
            9 => &textures.top.levels,
            _ => textures.layers[slot - 1]
                .as_ref()
                .map_or(&stand_in[..], |layer| &layer.levels),
        }
    };
    let views: Vec<wgpu::TextureView> = (0..10)
        .map(|slot| level_texture(device, queue, "terrain layer", layer_levels(slot)))
        .chain([
            level_texture(
                device,
                queue,
                "terrain mask",
                std::slice::from_ref(&textures.low),
            ),
            level_texture(
                device,
                queue,
                "terrain mask",
                textures
                    .high
                    .as_ref()
                    .map_or(&stand_in[..], std::slice::from_ref),
            ),
        ])
        .map(|texture| texture.create_view(&TextureViewDescriptor::default()))
        .collect();
    let masks = sampler(
        device,
        "terrain masks",
        textures.filtering,
        AddressMode::ClampToEdge,
    );
    let layers = sampler(
        device,
        "terrain layers",
        textures.filtering,
        AddressMode::Repeat,
    );
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("textured terrain uniform"),
        size: (TEXTURED_FLOATS * 4) as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(
        &uniform,
        0,
        bytemuck::cast_slice(&textured_params(textures)),
    );
    let mut entries = vec![
        BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::Sampler(&masks),
        },
        BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::Sampler(&layers),
        },
    ];
    entries.extend(views.iter().zip(3..).map(|(view, binding)| BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }));
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("textured terrain"),
        layout,
        entries: &entries,
    });
    GpuTextures {
        bind_group,
        uniform,
    }
}

/// The textured model pipeline: the fourth module, the frame's group and the
/// model's textures' group, the model's own vertex layout, its instance
/// buffer, and its coordinate buffer, with the lit depth and culling rules.
fn textured_model_pipeline(
    device: &Device,
    frame_layout: &BindGroupLayout,
    format: TextureFormat,
) -> TexturedPipeline {
    let texture_entry = |binding: u32| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("textured model"),
        entries: &[
            texture_entry(0),
            texture_entry(1),
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("textured model"),
        bind_group_layouts: &[Some(frame_layout), Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("textured model"),
        source: ShaderSource::Wgsl(textured_model_shader::textured_model_shader_source().into()),
    });
    let buffers = [
        Some(VertexBufferLayout {
            array_stride: VERTEX_BYTES,
            step_mode: VertexStepMode::Vertex,
            attributes: &VERTEX_ATTRIBUTES,
        }),
        Some(VertexBufferLayout {
            array_stride: INSTANCE_BYTES,
            step_mode: VertexStepMode::Instance,
            attributes: &INSTANCE_ATTRIBUTES,
        }),
        Some(VertexBufferLayout {
            array_stride: crate::COORDINATE_BYTES,
            step_mode: VertexStepMode::Vertex,
            attributes: &COORDINATE_ATTRIBUTES,
        }),
    ];
    let pipeline = build_pipeline(
        device,
        &pipeline_layout,
        format,
        &Variant {
            label: "textured models",
            module: &module,
            vertex: "vs_textured_model",
            fragment: "fs_textured_model",
            buffers: &buffers,
            cull: Some(Face::Back),
            depth_write: true,
            depth_compare: CompareFunction::Less,
        },
    );
    TexturedPipeline { pipeline, layout }
}

/// A model's two textures and the one sampler both are read through, bound
/// in a group of their own; the lookups repeat.
fn model_texture_group(
    device: &Device,
    queue: &Queue,
    layout: &BindGroupLayout,
    textures: &ModelTextures,
) -> BindGroup {
    let view = |label: &'static str, levels: &[TextureLevel]| {
        level_texture(device, queue, label, levels).create_view(&TextureViewDescriptor::default())
    };
    let colour = view("model colour texture", &textures.colour);
    let second = view("model second texture", &textures.second);
    let lookup = sampler(
        device,
        "model textures",
        textures.filtering,
        AddressMode::Repeat,
    );
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("textured model"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&colour),
            },
            BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&second),
            },
            BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&lookup),
            },
        ],
    })
}
