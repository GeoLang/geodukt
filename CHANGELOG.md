# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0] - 2026-12-30

### Added
- 2026-12-28: the operation `check` passes a layer through unchanged, or stops the run and lists
  the rows that break a rule: `not_empty`, `unique` and `min_area`.

### Changed
- 2026-12-28: `QualityRule::NotNull` is `NotEmpty` and counts blank text as empty. `Unique` leaves
  empty cells out.

## [0.5.0] - 2026-12-24

### Changed
- 2026-12-23: a run that cannot write `incremental.json` or `lineage.json` completes with a CLI
  warning and `state_errors` in the run record. The errors were discarded.
- 2026-12-23: the server keeps `incremental.json` and `lineage.json` per caller, in
  `.geodukt/<caller directory>/`. Every caller shared one pair of files.
- 2026-12-23: GeoPackage sources are read by geoplumb. Blob columns are left out, where they
  were read as garbled text. Text that is not UTF-8 and infinite numbers fail the read. A
  deprecated EPSG code is read as its replacement. A `fid` column that is not an integer
  primary key is kept as a property.
- 2026-12-23: a GeoPackage source uses its `crs` field, which was ignored. A layer whose
  `srs_id` has no row in `gpkg_spatial_ref_sys` fails the read without one, where it was read
  as EPSG:4326.

### Fixed
- 2026-12-23: `clip` on geoplumb returns the same parts as `clip` off it. It joined touching lines
  of one feature.
- 2026-12-23: a feature with a zero-length line part is no longer lost by a `clip` on geoplumb. A
  source with such a line runs off geoplumb.
- 2026-12-23: `filter`, `schema_map` and `expression` keep the source geometry of features that
  cross a tile seam. They merged touching parts and dropped collinear vertices.
- 2026-12-23: a line with no length is no longer dropped by a step on geoplumb.
- 2026-12-23: an `equals` filter drops a row whose value has another type, where the run failed.
  The column name must match case on both paths.
- 2026-12-23: a line that crosses longitude 0 is no longer split by a clip, and a `nearest` count
  that gives over 20 million pairs is refused before the search.
- 2026-12-23: a GeoJSON source is read in the CRS its `crs` member names, where it was read
  as EPSG:4326. A member that names no known CRS fails the read.

## [0.4.0] - 2026-12-22

### Added
- 2026-12-22: `geodukt serve --shared-source-root <DIR>`, repeatable, needs `--caller-root`.
  Every caller's sources may read under it, sinks may not. The server does not start if it
  overlaps a caller root.

### Fixed
- 2026-12-22: a GeoPackage source is opened read-only. A missing one was created as an empty
  file.

## [0.3.0] - 2026-12-22

### Security
- 2026-12-22: the server refuses to start when `PLATFORM_JWT_SECRET` is set but
  blank or under 32 bytes. An empty value turned authentication off, and a short
  one was accepted. Unset still turns it off.
- 2026-11-05: the shapefile reader refuses a `.shx` or `.dbf` that is a symlink,
  and the writer refuses a `.shx`, `.dbf` or `.prj` that is one, with or without
  `--caller-root`. `--caller-root` only checked the `.shp` path, so a symlinked
  sidecar let a run read or overwrite a file outside the caller's directory.
- 2026-11-05: a `PLATFORM_JWT_SECRET` that is set but not valid UTF-8 stops
  `geodukt serve` at startup with an error naming the variable. It used to
  count as unset, which turned auth off.
- 2026-10-04: `geodukt serve --caller-root <DIR>`, repeatable. With it set,
  `/run` refuses a source or sink path that does not resolve inside
  `<DIR>/<caller directory>` for the token's `sub`, and refuses a request with
  no verified caller. Without it, paths were opened as given, so an editor
  could read or write another user's files.
- 2026-10-04: the GeoPackage reader and writer refuse a layer name or property
  key outside `[A-Za-z0-9_]`. Both were formatted into SQL, and the writer ran
  them with `execute_batch`, so a manifest could run any SQL, `ATTACH` included.

### Fixed
- 2026-12-21: feature ids, strings and numbers, go from source to sink. GeoJSON
  ids and GeoPackage primary keys were read and then dropped, and a GeoPackage
  sink numbered its rows from 0. `dissolve` output has no ids. CSV and shapefile
  have no field for one.
- 2026-12-17: a GeoJSON sink writes EPSG:4326, reprojecting a layer in another
  CRS, where meters were written and read back as degrees. A NaN or infinite
  property fails the write, where it was written as 0.
- 2026-12-17: `incremental` runs again when the manifest, a shapefile sidecar or
  an output changed or an output is missing. A new `distance` gave back the old
  output. A skipped run has `"skipped": true` in its record.
- 2026-12-17: `spatial_join` reads a `join` step that ran on geoplumb, such as a
  `filter` right under its source, where it failed with "join not available".
- 2026-12-17: `expression` refuses a text it cannot parse, such as
  `population / area_km2`, which was written into every row as text. A fixed text
  now goes in single quotes, `"'census'"`. Division by 0, which gave 0, and a
  value that is not a string are refused as well.
- 2026-12-17: `$area` and `$length` fail on a layer in degrees, such as any
  GeoJSON source, where `$area / 4047` gave square degrees divided by 4047.
- 2026-12-17: `buffer` uses a plane centered near each feature. With one plane
  for the whole layer, a buffer 5000 km from its center was 10 percent too
  narrow in one direction.
- 2026-12-17: `filter` compares numbers by value, so `equals = 5` keeps 5.0 after
  a `reproject` or `buffer` too, and `equals = true` keeps the 1 of a GeoPackage.
- 2026-12-17: `/validate` and `/run` reject an unknown `join_type` before the run.
- 2026-12-17: `dissolve` unions multipolygons, and collects the lines and points
  of a group. A `buffer` followed by a `dissolve` gave back the first feature's
  buffer alone, a group of lines or points gave its first one, and a group with
  polygons left out its multipolygons.
- 2026-12-17: `dissolve` on a boolean column put true, false and null in one
  group named `__null__`. The `group_by` column now keeps its type, where
  numbers came out as text.
- 2026-12-17: a GeoPackage row with a NULL geometry is skipped, and one whose
  geometry cannot be decoded fails the read naming the row. Both were read as a
  point at 0,0.
- 2026-12-17: `spatial_join` with `contains` or `within` compares polygons, lines
  and multipoints, where everything but a point in a polygon matched nothing.
  Lines inside lines are refused. A join between two CRSs fails, where it matched
  nothing, and so does an unknown `join_type`, which ran as `intersects`.
- 2026-11-30: `expression` arithmetic on `$area`, `$length` or
  `$num_vertices`, such as `acres = "$area / 4047"`, computes from the
  geometry, where it used to look up a property named `$area` and write null.
- 2026-11-28: `reproject` and `buffer` fail with the coordinate and projicio's
  reason when a point cannot be converted, such as a latitude past 90 degrees.
  They used to keep the input coordinate, so `buffer` read lon/lat as metres
  and `reproject` wrote unconverted points under the new CRS.
- 2026-11-27: the run history file uses `synchronous = NORMAL`. Under the
  default every commit synced the WAL to disk, and on a slow disk writers from
  several processes queued past the 5 s busy timeout and failed with "database
  is locked". A run recorded just before a power loss or OS crash can now be
  lost, a server crash loses none.
- 2026-11-03: the GeoPackage writer drops a property key matching `fid` or
  `geom` in any case. `Fid` or `GEOM` failed at `CREATE TABLE` with a duplicate
  column error. The reader also skips the primary key and geometry columns when
  a file declares them in another case, such as `FID` or `GEOM`.
- 2026-10-19: the GeoPackage reader and writer accept any layer name or
  property key except an empty one or one holding a double quote or a NUL, so
  OSM keys like `addr:street` and a layer named `osm-pois 2026` now work. Every
  name goes into SQL inside double quotes, `PRAGMA table_info` included.
- 2026-10-19: reading a shapefile whose `.shx` or `.dbf` is missing fails with
  a message naming the missing file. The sidecar extension follows the case of
  the `.shp`, so `FOO.SHP` reads `FOO.SHX` and `FOO.DBF`.
- 2026-10-19: the GeoPackage reader refuses a file whose geometry or attribute
  column name holds a double quote or a NUL, naming the column, where the
  query used to fail. The writer refuses two property keys that differ only by
  case, such as `Name` and `name`, naming both, since SQLite column names
  ignore ASCII case.

### Changed
- 2026-12-17: projicio-core is 0.7.0 and geoplumb is locked to 0d0d3fc, whose
  CHANGELOGs list what changed since 0.2.1 and 95fb3ad. serde_json is
  1.0.157, which fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.
- 2026-12-04: a CRS without an EPSG code works end to end, on geoplumb
  b013f90. A source `crs`, `from_crs` and `to_crs` take `EPSG:<code>`, WKT,
  PROJJSON or a PROJ string, and a bad one fails the manifest parse. A `.prj`
  or GeoPackage srs matching no code reads as a CRS without one, the
  shapefile sink writes its `.prj` as ESRI WKT1, the GeoPackage sink writes
  its WKT, and the engine runs a collection in it. Each of these used to
  refuse or skip any CRS that was not `EPSG:<code>`. `/validate` shows such a
  CRS by its name.
- 2026-12-01: run `started_at` and `finished_at` are made with `jiff` in place
  of `chrono`, which RUSTSEC-2026-0543 flags, and geodukt-core drops its unused
  `chrono` dependency. The text is unchanged, three fraction digits and `Z`.
  `chrono` still comes in through `las`.
- 2026-11-30: rusqlite moves from 0.40 to 0.43 in geodukt-io and geodukt-server,
  with geoplumb locked at df4fcd2, which moves to 0.43 too, so the build links
  one sqlite.
- 2026-11-30: the shapefile sink builds the `.prj` from projicio's EPSG
  registry as single-line ESRI WKT1 with no trailing newline, the bytes
  ogr2ogr writes, where it used to write WKT1 with `AUTHORITY` from
  crs-definitions, which is no longer a dependency. A code projicio's
  registry does not hold still writes no `.prj`, and a code it holds but
  cannot build or write as ESRI WKT1 fails the sink. geoplumb is locked at
  5bcc0a3, whose shapefile reader identifies ESRI WKT1, so a shapefile geodukt
  writes reads back with its EPSG code.
- 2026-11-30: `expression` runs on geoplumb at the head of a pipeline, as
  `filter`, `schema_map` and `clip` do, unless a column uses `$area`,
  `$length`, `$num_vertices` or `$geom_type`. Both paths evaluate through
  geoplumb's `Expression`, which replaces geodukt's own evaluator. A feature
  with a NaN or infinite property now fails `expression` naming the property,
  and so does a column whose arithmetic gives NaN or infinity, where both used
  to be written as non-finite floats.
- 2026-11-28: `reproject` and `buffer` convert points as PROJ's `proj_trans`
  does, through projicio's 3D `convert` with a height of 0. A point outside
  every operation's area of use gets PROJ's answer, so a NAD27 point in Paris
  reprojects to WGS 84 unchanged where it used to fail.
- 2026-11-27: shapefile and CSV sources read through geoplumb's
  `read_shapefile` and `read_csv`, and GeoPackage sinks write through
  geoplumb's `write_geopackage`. geodukt-io's own copies are deleted. A
  source's `crs` now sets the CRS of a CSV, and of a shapefile, whose `.prj`
  is read when it is absent, so a shapefile with neither fails. Whole-number
  dBase columns read as integers, logical columns as booleans, `.cpg` and
  `.dbf` encodings are decoded, a null shape is skipped instead of reading as
  the origin point, CSV headers keep their case, and a coordinate that is not
  a number fails the read naming its line instead of reading as 0. A
  GeoPackage sink replaces its layer in one transaction with an R-tree index,
  keeps the file's other layers, and fails on a file that is not a
  GeoPackage, a CRS that is not an EPSG code, or a NaN. A symlinked `.prj` or
  `.cpg` beside a shapefile source is refused like `.shx` and `.dbf`.
- 2026-11-04: token checks use the shared `platform-auth` crate. A token with an
  empty `sub`, a `geolang_use` claim, an `agora_use` claim, a `token_use` set to
  null, a non-string `aud` or a `name` that is a number, boolean, array or object
  is now 401 on the gated routes. A platform token whose `scope` claim is not an
  array of strings is no longer refused for that claim, its `role` decides.
- 2026-11-04: CI and the release workflow call the reusable workflows in
  `GeoLang/.github`. The `geodukt-<target>.tar.gz` archives and the image tags
  are unchanged.
- 2026-10-28: the GeoPackage reader decodes geometry with topoi's
  `read_geopackage_geometry`. A blob flagged empty reads as an empty geometry
  collection, and an invalid envelope type reads as the origin point.
- 2026-09-16: the README and the docs page no longer call geodukt "dbt for
  spatial data". It runs ten spatial transforms over four formats from a TOML
  manifest, which the taglines now say instead.

### Added
- 2026-12-22: `POST /statistics` fits linear regression (`ols`) for up to 50,000
  features and geographically weighted regression (`gwr`) for up to 20,000.
- 2026-12-22: `POST /statistics` computes Moran's I, local Moran's I and Getis-Ord
  Gi* of one column with nubis, for up to 50,000 features.
- `spatial_join` runs from a manifest. `join` names the earlier step to join
  against, the DAG treats it as a second parent, and `/validate` rejects a
  join that leaves it out. `join_type` is still optional (`intersects` by
  default).

### Removed
- 2026-09-23: the `cache`, `cdc`, `streaming`, `template`, `testing` and
  `visual` modules of `geodukt-core`, which nothing in the workspace or any
  sibling repo used: `crates/geodukt-core/src/cache.rs` (last held at
  15ba894), `cdc.rs` (9cb0492), `streaming.rs` (27fb9f4), `template.rs`
  (15ba894), `testing.rs` (27fb9f4) and `visual.rs` (099a356).
- 2026-09-02: the `geodukt-plugins` crate and the `cloud_io` and `database_io`
  modules of `geodukt-io`. No code called any of them. The `object_store`,
  `tokio`, `bytes` and `futures` dependencies of `geodukt-io` went with them.

### Fixed
- `quality = true` validates engine-resident transforms. A pull materializes
  when quality is on so GeometryValid runs, and an invalid geometry fails that
  transform the same way as the local path.
- Lineage no longer records a 1:1 index mapping unless the operation preserves
  feature order. Filter, clip and dissolve record node-level provenance.
  Resident transforms write lineage too, so `lineage = true` is not an empty
  `records` array when the work stayed on the engine.

### Changed
- 2026-08-15: `Pipeline::execute` runs independent DAG waves through
  `ParallelScheduler`. Sources in a wave load together, engine-resident
  transforms stay sequential, local transforms and sinks in that wave
  run together. `SourceReader`, `TransformOp` and `SinkWriter` are
  `Send + Sync`.
- 2026-08-15: `[project] incremental`, `lineage` and `quality` are real.
  Incremental hashes sources and skips a run when none changed; lineage
  writes `.geodukt/lineage.json`; quality fails a transform with invalid
  geometries. `diff` still compares manifest names.
- 2026-08-12: the cdc feature hash encodes geometry and property values itself
  instead of feeding their `Debug` output to the hasher, so a topoi release that
  reformats `FeatureGeometry` no longer moves geodukt's hashes. Every variant is
  matched by name, an added upstream variant stops the build here rather than
  hashing as something else, coordinates go in as their float bits, and each
  string and list carries its length so two different shapes cannot produce the
  same bytes. The hashes themselves all changed, which the golden test now pins.
  Nothing stores a feature hash between runs, so the first run after this reads
  the same as any other
- `toml` moved to 1.1 in all four crates, a manifest and lockfile change only:
  the feature set is unchanged from 0.9 and every surface the repo uses
  (`toml::Value`, `from_str`, `to_string_pretty`, both error types) compiles
  as before. `/validate` error text still carries line, column and a source
  snippet, and the duplicate winnow the 0.9 tree carried is gone
- sqlite hands out run ids instead of the server picking them with
  `MAX(id) + 1`, which two processes on one database file could read before
  either had inserted, so both wrote the same id and the loser answered 500. A
  file-backed history also opens in WAL with a busy timeout, so a second writer
  waits its turn rather than failing on the spot. Ids now start at 1 rather than
  0, since that is where sqlite starts counting; an existing history keeps its
  ids and carries on from the highest one
- `petgraph` moved to 0.8. The manifest DAG builds and sorts on the same
  `DiGraph` and `toposort` shapes as before, so pipeline construction and
  execution order are untouched
- `rusqlite` moved to 0.40, so the SQLite the binary bundles is 3.53 rather
  than 3.46. The run history and the GeoPackage reader and writer call the same
  connection, statement and value APIs as before, so neither needed changing.
  One caveat for later code: 0.40 puts the `u64`/`usize` `ToSql`/`FromSql`
  impls behind a `fallible_uint` feature that is off by default, harmless here
  because the run store converts through `i64` at both ends, but binding a
  `usize` directly would fail to compile
- `toml` moved to 0.9, which parses through `toml_parser` instead of
  `toml_edit`. `toml::Value`, the manifest round trip and the two error types
  kept their shapes, and a parse failure still points at the line and column
  that broke, which is what `/validate` hands back
- `sha2` moved to 0.11, whose digest output no longer formats itself as hex, so
  geodukt-core encodes the bytes itself. The hex strings are unchanged byte for
  byte, which golden tests now pin, so incremental state files and feature
  hashes written by an older build still match what this build computes
- The run history is kept in sqlite instead of a vector that died with the
  process, so `GET /runs` and `GET /runs/{id}` still answer after a restart.
  `GEODUKT_RUNS_DB` names the database file, which is created if it is not
  there, and unset means an in-memory database, the same single read and write
  path either way. A row carries the run id and the caller's `sub` as columns,
  which is what the two routes order and filter by, and the record itself as
  JSON. Ids carry on from what is stored, so they stay insertion ordered across
  restarts. A run whose record cannot be stored answers 500, where before there
  was no way for recording to fail
- `Pipeline::execute` runs the engine-mappable head of a pipeline on a
  [geoplumb](https://github.com/GeoLang/geoplumb) pull graph. A source whose
  data the engine can hold and whose next operation is `filter`, `schema_map`
  or `clip` becomes a `VecSrc`, that run of operations becomes elements, and
  the features come back at the first node the engine cannot run: a
  full-extent pull whose tile fragments are dissolved into whole features.
  A source feeding only sinks or operations the engine does not run stays off
  it, as does an operation the caller never registered, which still fails the
  run as an unknown operation. Manifests, the CLI and the REST API are
  unchanged, and an operation reports the same per-step feature count wherever
  it runs
- Breaking: `clip` cuts lines where they cross the boundary and drops points
  outside it, where it used to pass both through untouched, so a clip over
  lines or points now reports fewer features and less geometry than it did.
  `ClipTransform` and the engine's clip both call topoi's `clip_to_boundary`,
  so a chain gets the same answer whether or not the engine ran it, and
  `POST /gp/clip` cuts the same way. A multi-polygon boundary is honoured
  whole, where the old clip used only its first polygon
- A polygon wide enough to cross engine tile seams comes back geometrically
  equal but not vertex for vertex: merging its fragments rebuilds the rings,
  which drops collinear vertices
- Geometry now comes from topoi and coordinate transforms from projicio, both
  pure Rust, replacing the `geo`, `proj` and `geozero` crates. `Feature.geometry`
  is a `topoi_core::geojson::FeatureGeometry`, which drops the `Line`, `Rect` and
  `Triangle` variants a reader never produced and adds `GeometryCollection` to
  the GeoPackage writer. Building geodukt no longer needs a PROJ system library
  or its CRS database, so the `reproject` cargo feature is gone and reproject and
  buffer are always available
- Breaking: a transform that leaves out a parameter its operation cannot run
  without is rejected by `/validate`, `/run` and the CLI, naming the transform,
  the operation and what the parameter is for. `buffer.distance`,
  `simplify.epsilon`, `reproject.to_crs`, `filter.field`, `filter.equals`,
  `expression.expressions` and all four `clip` edges are required and no longer
  carry a default, and `schema_map` needs at least one of `rename`, `drop` and
  `add`. A manifest that relied on one of those defaults now fails instead of
  producing output nobody asked for

### Added
- Run records carry `started_at` and `finished_at`, RFC 3339 in UTC, read before
  the pipeline starts and when the run ends and the record is stored. Failed
  runs carry both too, so a client can order the history by time rather than by
  id. Every other field of the record, and both routes' status codes and
  filtering, are unchanged
- `POST /validate`: check a manifest without running it, returning the step
  order and per-step details, or a problem tagged `toml`, `graph`, `operation`,
  or `format`
- `GET /operations`: catalog of every transform operation and source/sink format
  a manifest may name, generated from the tables the engine dispatches on
- Run records keep the manifest TOML, so `GET /runs/{id}` is enough to repeat a run
- Failed runs are recorded like completed ones, so `/runs` and `/runs/{id}` show
  them. `POST /run` answers a failure with 422 and the run record, whose `status`
  is `{"Failed": "<reason>"}`. The success response is unchanged
- The run history is gated when `PLATFORM_JWT_SECRET` is set: `GET /runs` and
  `GET /runs/{id}` need a platform JWT of any role, an admin reads every
  caller's runs, and every other role reads only the runs recorded for its own
  `sub`, with someone else's run answering 404. Without the secret both routes
  stay open and unfiltered, as `POST /run` does

- Declarative pipeline manifest (geodukt.toml) with TOML parsing
- DAG execution engine with topological sorting (petgraph)
- Pipeline executor with pluggable source/transform/sink traits
- Feature collection data model with geometry + properties
- Buffer transform (bounding rect expansion)
- Centroid transform (geometry → centroid point)
- Filter transform (property-based feature filtering)
- Transform registry with named operation lookup
- GeoJSON source reader and sink writer
- GeoPackage source and sink, with a `layer` parameter, geometry as GeoPackage
  binary, typed attribute columns, and CRS round trips
- Shapefile source and sink, writing the .shp/.shx/.dbf sidecars and a .prj,
  and rejecting collections a shapefile cannot represent
- CSV source and sink, carrying point geometry as lon/lat columns and rejecting
  geometry the format cannot hold
- CLI tool: `run`, `validate`, `graph`, `init` subcommands
- GitHub Actions CI (Ubuntu, Windows, macOS)
- AGPL-3.0-or-later license

### Fixed
- `/gp/dissolve` and `/gp/simplify` passed `field` and `tolerance` while the
  transforms read `group_by` and `epsilon`, so both parameters were ignored. The
  endpoints now take the names the transforms read, and `/gp/catalog` is
  generated from the registry table instead of a hand-written copy
- The README pipeline example set `clip_to` on a clip transform, which nothing
  reads. It now uses the bounding box parameters clip actually takes
