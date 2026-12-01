//! The terrain grid.

use crate::Error;
use supercom_scmap::Map;

/// The terrain as a whole-heightmap triangle grid: one vertex per sample,
/// two triangles per cell. Coordinates are world units: x east along
/// columns, y up, z south along rows.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct TerrainMesh {
    /// Cells along x.
    pub columns: u32,
    /// Cells along z.
    pub rows: u32,
    /// One `[x, y, z]` per sample, row by row.
    pub positions: Vec<[f32; 3]>,
    /// One unit normal per vertex, in the order of `positions`.
    pub normals: Vec<[f32; 3]>,
    /// Triangle corner indices into `positions`, three per triangle,
    /// counter-clockwise seen from above.
    pub indices: Vec<u32>,
    /// The lowest vertex elevation, the lower end of the height range the
    /// normalization uses.
    pub lowest: f32,
    /// The highest vertex elevation.
    pub highest: f32,
    /// Extent along x in world units, from the map's header.
    pub width: f32,
    /// Extent along z in world units, from the map's header.
    pub height: f32,
    /// The hierarchy of block maxima the highest-ground query walks, built
    /// once with the mesh (REN-159).
    blocks: Blocks,
}

/// One level of the hierarchy: the highest vertex elevation of each block of
/// `2^level` by `2^level` cells, row by row.
#[derive(Clone, Debug, PartialEq)]
struct Level {
    columns: u32,
    rows: u32,
    highest: Vec<f32>,
}

/// Block maxima for blocks of 2, 4, 8, ... cells a side, up to the level
/// whose one block holds the whole grid; the cells themselves are read from
/// the vertices.
#[derive(Clone, Debug, PartialEq)]
struct Blocks {
    levels: Vec<Level>,
}

impl Blocks {
    /// The hierarchy over `heights`, the vertex elevations of a grid of
    /// `grid` cells, row by row.
    fn build(heights: &[f32], grid: Grid) -> Result<Self, Error> {
        let Grid { columns, rows } = grid;
        let stride = columns + 1;
        let mut levels: Vec<Level> = Vec::new();
        let (mut across, mut down) = (columns, rows);
        while across > 1 || down > 1 {
            let (next_across, next_down) = (across.div_ceil(2), down.div_ceil(2));
            let mut highest = Vec::with_capacity(grid.slot(next_across * next_down)?);
            for bz in 0..next_down {
                for bx in 0..next_across {
                    let mut top = f32::NEG_INFINITY;
                    if let Some(below) = levels.last() {
                        // The 2 by 2 blocks of the level below that exist.
                        for j in (2 * bz)..(2 * bz + 2).min(down) {
                            for i in (2 * bx)..(2 * bx + 2).min(across) {
                                let at = grid.slot(j * below.columns + i)?;
                                top = top.max(below.highest.get(at).copied().unwrap_or(top));
                            }
                        }
                    } else {
                        // The vertices the 2 by 2 cells span, edges included.
                        for j in (2 * bz)..=(2 * bz + 2).min(rows) {
                            for i in (2 * bx)..=(2 * bx + 2).min(columns) {
                                let at = grid.slot(j * stride + i)?;
                                top = top.max(heights.get(at).copied().unwrap_or(top));
                            }
                        }
                    }
                    highest.push(top);
                }
            }
            levels.push(Level {
                columns: next_across,
                rows: next_down,
                highest,
            });
            (across, down) = (next_across, next_down);
        }
        Ok(Self { levels })
    }
}

/// The `f32` for a count: exact up to 2^24, and every installed cell count
/// (at most 4096) converts exactly; a count past 2^24 rounds.
#[expect(
    clippy::cast_precision_loss,
    reason = "std has no lossless u32 to f32 conversion; cell counts reach 4096"
)]
fn to_f32(n: u32) -> f32 {
    n as f32
}

/// The vertex count of a grid of `columns` by `rows` cells,
/// `(columns + 1) * (rows + 1)`.
///
/// # Errors
/// [`Error::TooManyVertices`] when the count exceeds `u32::MAX`, which
/// 32-bit indices cannot address.
pub fn grid_vertex_count(columns: u32, rows: u32) -> Result<u32, Error> {
    let too_many = Error::TooManyVertices { columns, rows };
    (u64::from(columns) + 1)
        .checked_mul(u64::from(rows) + 1)
        .and_then(|count| u32::try_from(count).ok())
        .ok_or(too_many)
}

/// Bytes of one vertex as the renderer uploads it: position and normal, six
/// `f32`.
pub const VERTEX_BYTES: u64 = 24;

/// Bytes of one 32-bit index.
pub const INDEX_BYTES: u64 = 4;

/// Whether a grid of `columns` by `rows` cells fits a device whose largest
/// buffer is `max_buffer_size` bytes: both the vertex buffer
/// ([`VERTEX_BYTES`] per vertex) and the index buffer ([`INDEX_BYTES`] times
/// six per cell) must fit. Pure, so a caller runs it before building the
/// grid.
///
/// # Errors
/// [`Error::GridTooLarge`] naming the first buffer that would exceed the
/// limit, the vertex buffer before the index buffer.
pub fn grid_fits(columns: u32, rows: u32, max_buffer_size: u64) -> Result<(), Error> {
    let vertices = (u128::from(columns) + 1) * (u128::from(rows) + 1);
    let cells = u128::from(columns) * u128::from(rows);
    for (buffer, bytes) in [
        ("vertex", vertices * u128::from(VERTEX_BYTES)),
        ("index", cells * 6 * u128::from(INDEX_BYTES)),
    ] {
        if bytes > u128::from(max_buffer_size) {
            return Err(Error::GridTooLarge {
                columns,
                rows,
                buffer,
                bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
                limit: max_buffer_size,
            });
        }
    }
    Ok(())
}

impl TerrainMesh {
    /// Builds the grid for `map`: vertex `(i, j)` at x = `i` times (map
    /// width / columns), z = `j` times (map height / rows), and y = sample
    /// times the stored scale.
    ///
    /// # Errors
    /// [`Error::ZeroCells`], [`Error::BadExtent`], [`Error::NonFiniteScale`],
    /// [`Error::TooManyVertices`], [`Error::SampleCount`],
    /// [`Error::NonFiniteElevation`], or [`Error::NonFiniteNormal`] when the
    /// map cannot form a grid.
    pub fn build(map: &Map) -> Result<Self, Error> {
        let heightmap = &map.heightmap;
        let (columns, rows) = (heightmap.width, heightmap.height);
        if columns == 0 || rows == 0 {
            return Err(Error::ZeroCells { columns, rows });
        }
        let (width, height) = (map.width, map.height);
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return Err(Error::BadExtent { width, height });
        }
        if !heightmap.scale.is_finite() {
            return Err(Error::NonFiniteScale {
                scale: heightmap.scale,
            });
        }
        let vertex_count = grid_vertex_count(columns, rows)?;
        let grid = Grid { columns, rows };
        if grid.slot(vertex_count)? != heightmap.samples.len() {
            return Err(Error::SampleCount {
                expected: u64::from(vertex_count),
                found: heightmap.samples.len(),
            });
        }

        let heights: Vec<f32> = heightmap
            .samples
            .iter()
            .map(|&sample| f32::from(sample) * heightmap.scale)
            .collect();
        if heights.iter().any(|h| !h.is_finite()) {
            return Err(Error::NonFiniteElevation);
        }
        let lowest = heights.iter().copied().fold(f32::INFINITY, f32::min);
        let highest = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max);

        let stride = columns + 1;
        let cell_x = width / to_f32(columns);
        let cell_z = height / to_f32(rows);

        let mut positions = Vec::with_capacity(heights.len());
        for j in 0..=rows {
            for i in 0..stride {
                let at = grid.slot(j * stride + i)?;
                positions.push([to_f32(i) * cell_x, heights[at], to_f32(j) * cell_z]);
            }
        }

        let normals = normals(&heights, grid, cell_x, cell_z)?;
        let indices = indices(grid)?;
        let blocks = Blocks::build(&heights, grid)?;

        Ok(Self {
            columns,
            rows,
            positions,
            normals,
            indices,
            lowest,
            highest,
            width,
            height,
            blocks,
        })
    }
}

impl TerrainMesh {
    /// The height of the drawn surface under `(x, z)`: the surface of the
    /// two triangles of the cell that holds the point, split from the
    /// cell's north-east vertex to its south-west one as the indices are,
    /// interpolated linearly within the triangle. `None` for a point
    /// outside the extent from 0 to [`TerrainMesh::width`] along x and from
    /// 0 to [`TerrainMesh::height`] along z, edges included, and for a
    /// coordinate that is not finite.
    #[must_use]
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let in_extent = |v: f32, limit: f32| v.is_finite() && (0.0..=limit).contains(&v);
        if !(in_extent(x, self.width) && in_extent(z, self.height)) {
            return None;
        }
        let (column, u) = locate(x, self.width, self.columns)?;
        let (row, v) = locate(z, self.height, self.rows)?;
        let stride = self.columns + 1;
        let at = |i: u32, j: u32| {
            let index = usize::try_from(j * stride + i).ok()?;
            self.positions.get(index).map(|p| p[1])
        };
        let (north_west, north_east) = (at(column, row)?, at(column + 1, row)?);
        let (south_west, south_east) = (at(column, row + 1)?, at(column + 1, row + 1)?);
        // The cell is split from its north-east vertex to its south-west one,
        // where u + v is 1.
        Some(if u + v <= 1.0 {
            north_west + u * (north_east - north_west) + v * (south_west - north_west)
        } else {
            south_east
                + (1.0 - u) * (south_west - south_east)
                + (1.0 - v) * (north_east - south_east)
        })
    }
}

/// A disc about `(x, z)` with the radius whose square is `radius_squared`.
#[derive(Clone, Copy)]
struct Disc {
    x: f32,
    z: f32,
    radius_squared: f32,
}

/// A block of the hierarchy: `level` 0 is a single cell, and `(column,
/// row)` counts blocks of its level from the north-west.
#[derive(Clone, Copy)]
struct Block {
    level: usize,
    column: u32,
    row: u32,
}

/// What a walk of the hierarchy has found.
struct Walk {
    highest: f32,
    opened: usize,
}

/// The coordinate of grid line `k` of `cells` along an axis of `extent`.
fn edge(k: u32, cells: u32, extent: f32) -> f32 {
    if k == cells {
        extent
    } else {
        to_f32(k) * extent / to_f32(cells)
    }
}

impl TerrainMesh {
    /// As [`TerrainMesh::highest_within`], with the number of blocks and
    /// cells the query opened, which a test reads instead of a clock.
    #[must_use]
    pub fn highest_within_opened(&self, x: f32, z: f32, radius: f32) -> (Option<f32>, usize) {
        if !(x.is_finite() && z.is_finite() && radius.is_finite()) || radius < 0.0 {
            return (None, 0);
        }
        let disc = Disc {
            x,
            z,
            radius_squared: radius * radius,
        };
        let top = Block {
            level: self.blocks.levels.len(),
            column: 0,
            row: 0,
        };
        let mut walk = Walk {
            highest: f32::NEG_INFINITY,
            opened: 0,
        };
        self.open(top, disc, &mut walk);
        (
            walk.highest.is_finite().then_some(walk.highest),
            walk.opened,
        )
    }

    /// The highest drawn ground within `radius` of `(x, z)`: the highest
    /// vertex elevation among the cells whose closed rectangle meets the
    /// closed disc. It is never below the drawn surface inside the disc and
    /// never above the highest vertex of the cells the disc touches. `None`
    /// for a disc that meets no cell, for a point or a radius that is not
    /// finite, and for a radius below 0. It walks a hierarchy of block
    /// maxima, opening only the blocks the disc's edge crosses (REN-159).
    #[must_use]
    pub fn highest_within(&self, x: f32, z: f32, radius: f32) -> Option<f32> {
        self.highest_within_opened(x, z, radius).0
    }

    /// Walks `block` against `disc`: skipped when the disc misses its
    /// rectangle, answered by its maximum when the disc covers it, opened
    /// into its four blocks otherwise.
    fn open(&self, block: Block, disc: Disc, walk: &mut Walk) {
        walk.opened += 1;
        let (columns, rows) = (self.columns, self.rows);
        let shift = u32::try_from(block.level).unwrap_or(u32::MAX);
        let side = 1_u32.checked_shl(shift).unwrap_or(u32::MAX);
        let first = (
            block.column.saturating_mul(side),
            block.row.saturating_mul(side),
        );
        let end = (
            first.0.saturating_add(side).min(columns),
            first.1.saturating_add(side).min(rows),
        );
        let (x0, x1) = (
            edge(first.0, columns, self.width),
            edge(end.0, columns, self.width),
        );
        let (z0, z1) = (
            edge(first.1, rows, self.height),
            edge(end.1, rows, self.height),
        );
        let near = |lo: f32, hi: f32, at: f32| (lo - at).max(at - hi).max(0.0);
        let far = |lo: f32, hi: f32, at: f32| (at - lo).abs().max((at - hi).abs());
        let (nx, nz) = (near(x0, x1, disc.x), near(z0, z1, disc.z));
        if nx * nx + nz * nz > disc.radius_squared {
            return;
        }
        let (fx, fz) = (far(x0, x1, disc.x), far(z0, z1, disc.z));
        let covered = fx * fx + fz * fz <= disc.radius_squared;
        if block.level == 0 {
            // A cell the disc meets answers by its four corners.
            walk.highest = walk.highest.max(self.corner_maximum(first.0, first.1));
        } else if covered {
            let level = block.level - 1;
            let found = self.blocks.levels.get(level).and_then(|l| {
                let at = usize::try_from(block.row * l.columns + block.column).ok()?;
                l.highest.get(at).copied()
            });
            walk.highest = walk.highest.max(found.unwrap_or(f32::NEG_INFINITY));
        } else {
            for (dz, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let child = Block {
                    level: block.level - 1,
                    column: 2 * block.column + dx,
                    row: 2 * block.row + dz,
                };
                let below = shift - 1;
                let origin = (
                    child.column.saturating_mul(1 << below),
                    child.row.saturating_mul(1 << below),
                );
                if origin.0 < columns && origin.1 < rows {
                    self.open(child, disc, walk);
                }
            }
        }
    }

    /// The highest of the four corner vertices of cell `(column, row)`.
    fn corner_maximum(&self, column: u32, row: u32) -> f32 {
        let stride = self.columns + 1;
        [(0, 0), (1, 0), (0, 1), (1, 1)]
            .iter()
            .filter_map(|(dx, dz)| {
                let at = usize::try_from((row + dz) * stride + column + dx).ok()?;
                self.positions.get(at).map(|p| p[1])
            })
            .fold(f32::NEG_INFINITY, f32::max)
    }
}

/// The cell of `cells` along an axis of `extent` that holds `coordinate`,
/// and the fraction of the cell it lies at; the far edge belongs to the last
/// cell. `None` for an axis with no cell.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0 up to the last cell before the cast"
)]
fn locate(coordinate: f32, extent: f32, cells: u32) -> Option<(u32, f32)> {
    let last = cells.checked_sub(1)?;
    let scaled = coordinate / (extent / to_f32(cells));
    let cell = scaled.floor().clamp(0.0, to_f32(last)) as u32;
    Some((cell, scaled - to_f32(cell)))
}

/// The cell counts of a grid whose vertex count already fits 32 bits.
#[derive(Clone, Copy)]
struct Grid {
    columns: u32,
    rows: u32,
}

impl Grid {
    /// A grid position as a slice index; fails only where `usize` is
    /// narrower than 32 bits, which makes the grid too large to address.
    fn slot(self, n: u32) -> Result<usize, Error> {
        usize::try_from(n).map_err(|_| Error::TooManyVertices {
            columns: self.columns,
            rows: self.rows,
        })
    }
}

/// Unit normals from the height differences across each vertex along x and
/// z (one-sided at an edge): `(-dh/dx, 1, -dh/dz)` normalized.
fn normals(heights: &[f32], grid: Grid, cell_x: f32, cell_z: f32) -> Result<Vec<[f32; 3]>, Error> {
    let Grid { columns, rows } = grid;
    let stride = columns + 1;
    let mut out = Vec::with_capacity(heights.len());
    for j in 0..=rows {
        let (up, down) = (j.saturating_sub(1), (j + 1).min(rows));
        for i in 0..stride {
            let (left, right) = (i.saturating_sub(1), (i + 1).min(columns));
            let h = |col: u32, row: u32| -> Result<f32, Error> {
                Ok(heights[grid.slot(row * stride + col)?])
            };
            let dx = (h(right, j)? - h(left, j)?) / (to_f32(right - left) * cell_x);
            let dz = (h(i, down)? - h(i, up)?) / (to_f32(down - up) * cell_z);
            let length = (dx * dx + dz * dz + 1.0).sqrt();
            let normal = [-dx / length, 1.0 / length, -dz / length];
            // A slope whose square overflows makes the length infinite and
            // the normal zero: finite, but not a unit vector.
            if !(length.is_finite() && normal.iter().all(|c| c.is_finite())) {
                return Err(Error::NonFiniteNormal);
            }
            out.push(normal);
        }
    }
    Ok(out)
}

/// Two triangles per cell, split from the north-east vertex to the
/// south-west one and wound counter-clockwise seen from above.
fn indices(grid: Grid) -> Result<Vec<u32>, Error> {
    let Grid { columns, rows } = grid;
    let stride = columns + 1;
    let count = u64::from(columns) * u64::from(rows) * 6;
    let capacity = usize::try_from(count).map_err(|_| Error::TooManyVertices { columns, rows })?;
    let mut out = Vec::with_capacity(capacity);
    for j in 0..rows {
        for i in 0..columns {
            let north_west = j * stride + i;
            let north_east = north_west + 1;
            let south_west = north_west + stride;
            let south_east = south_west + 1;
            out.extend_from_slice(&[
                north_west, south_west, north_east, north_east, south_west, south_east,
            ]);
        }
    }
    Ok(out)
}
