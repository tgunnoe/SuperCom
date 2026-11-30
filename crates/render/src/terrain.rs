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

impl TerrainMesh {
    /// As [`TerrainMesh::highest_within`], with the number of blocks and
    /// cells the query opened, which a test reads instead of a clock.
    #[must_use]
    pub fn highest_within_opened(&self, x: f32, z: f32, radius: f32) -> (Option<f32>, usize) {
        (self.highest_within(x, z, radius), usize::MAX)
    }

    /// The highest drawn ground within `radius` of `(x, z)`: the highest
    /// vertex elevation among the cells whose closed rectangle meets the
    /// closed disc, a cell the disc meets only on its west or north edge
    /// included. It is never below the drawn surface inside the disc and
    /// never above the highest vertex of the cells the disc touches. `None`
    /// for a disc that meets no cell, for a point or a radius that is not
    /// finite, and for a radius below 0.
    #[must_use]
    pub fn highest_within(&self, x: f32, z: f32, radius: f32) -> Option<f32> {
        if !(x.is_finite() && z.is_finite() && radius.is_finite()) || radius < 0.0 {
            return None;
        }
        if x + radius < 0.0
            || x - radius > self.width
            || z + radius < 0.0
            || z - radius > self.height
        {
            return None;
        }
        let (cell_x, cell_z) = (
            self.width / to_f32(self.columns),
            self.height / to_f32(self.rows),
        );
        // The disc about its centre covers a cell's rectangle when it
        // covers the rectangle's farthest corner, so a disc that covers the
        // extent's four corners reaches every cell.
        let covers = |cx: f32, cz: f32| (cx - x).hypot(cz - z) <= radius;
        if covers(0.0, 0.0)
            && covers(self.width, 0.0)
            && covers(0.0, self.height)
            && covers(self.width, self.height)
        {
            return Some(self.highest);
        }
        let last_row = self.rows.checked_sub(1)?;
        let stride = usize::try_from(self.columns).ok()? + 1;
        let first_row = first_cell_of(z - radius, cell_z, last_row);
        let end_row = cell_of(z + radius, cell_z, last_row);
        let mut highest = f32::NEG_INFINITY;
        for row in first_row..=end_row {
            // The nearest the row's cells come to the centre along z.
            let (top, bottom) = (to_f32(row) * cell_z, to_f32(row + 1) * cell_z);
            let along_z = (top - z).max(z - bottom).max(0.0);
            if along_z > radius {
                continue;
            }
            let half = (radius * radius - along_z * along_z).sqrt();
            let last_column = self.columns.checked_sub(1)?;
            let first = first_cell_of(x - half, cell_x, last_column);
            let end = cell_of(x + half, cell_x, last_column);
            let (north, south) = (
                usize::try_from(row).ok()? * stride,
                usize::try_from(row + 1).ok()? * stride,
            );
            for column in usize::try_from(first).ok()?..=usize::try_from(end).ok()? + 1 {
                for index in [north + column, south + column] {
                    if let Some(p) = self.positions.get(index) {
                        highest = highest.max(p[1]);
                    }
                }
            }
            if highest >= self.highest {
                break;
            }
        }
        highest.is_finite().then_some(highest)
    }
}

/// The index of the first cell of `size` along an axis that a disc reaching
/// down to `coordinate` meets: the cell that holds it, or the one before when
/// it lies exactly on a boundary, which that cell meets on its far edge.
#[expect(
    clippy::float_cmp,
    reason = "a coordinate exactly on a cell boundary is the case this decides"
)]
fn first_cell_of(coordinate: f32, size: f32, last: u32) -> u32 {
    let scaled = coordinate / size;
    let held = cell_of(coordinate, size, last);
    if scaled > 0.0 && scaled == scaled.floor() {
        held.saturating_sub(1)
    } else {
        held
    }
}

/// The index of the cell of `size` along an axis that holds `coordinate`,
/// clamped from 0 to `last`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0 up to the last cell before the cast"
)]
fn cell_of(coordinate: f32, size: f32, last: u32) -> u32 {
    (coordinate / size).floor().clamp(0.0, to_f32(last)) as u32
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
