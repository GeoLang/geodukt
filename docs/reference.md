# Geodukt reference

[Project overview](../README.md)

[![CI](https://github.com/GeoLang/geodukt/actions/workflows/ci.yml/badge.svg)](https://github.com/GeoLang/geodukt/actions)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](../LICENSE)

A declarative geospatial ETL pipeline: eleven transforms over GeoJSON, GeoPackage, Shapefile and CSV, defined in one TOML manifest.

Geodukt resolves the dependencies between sources, transforms and sinks, runs the graph wave by wave, and writes each sink in the format it names.

## Features

- **TOML manifests** that list sources, transforms and sinks. The order comes from the inputs each node names.
- **DAG execution** in waves of independent nodes. The sources and the local transforms and sinks inside one wave run concurrently under rayon.
- **Transforms**: reproject, clip, buffer, simplify, centroid, dissolve, filter, expression, schema_map, spatial_join, check. The set is fixed, a manifest cannot name anything else.
- **Formats**: sources and sinks read and write GeoJSON, GeoPackage, Shapefile and CSV.
- **No PROJ, GEOS or GDAL**: geometry comes from [topoi](https://github.com/GeoLang/topoi) and coordinate transforms from [projicio](https://github.com/GeoLang/projicio). The build still needs a C toolchain, because `geodukt-io` and `geodukt-server` use rusqlite with `bundled`, which compiles SQLite.
- **Project flags** on `[project]`, all off by default:
  - `quality = true` fails a transform whose output holds an invalid geometry, including `filter`, `schema_map`, `clip` and `expression` when they run on geoplumb.
  - `incremental = true` hashes the manifest, the source files and the outputs into `incremental.json` and skips the run when none changed. The `.shx`, `.dbf`, `.prj` and `.cpg` beside a shapefile and the `-wal` beside a GeoPackage count as part of it.
  - `lineage = true` writes `lineage.json` after a successful run. Feature index mappings are recorded only for operations that keep feature order. Filter, clip and dissolve record node-level provenance.
  - Both files are in `.geodukt/` in the working directory, not beside the manifest. The server keeps each caller's in `.geodukt/<caller directory>/`, named as in [Caller directories](#caller-directories), and those of a run without a verified caller in `.geodukt/`. A run whose outputs were written but whose state files could not be still completes: the CLI prints a warning to stderr and exits 0, and the server lists the errors in the run record's `state_errors`.
- **REST API**: `/validate` checks a manifest without running it, `/operations` lists every operation and format a manifest may name, `/run` and `/runs` execute and record runs, `/gp/*` runs single operations over GeoJSON, and `/statistics` tests a column for clusters or fits a regression.

## Quick Start

Geodukt is not on crates.io. A `v*` tag builds `geodukt` for x86_64 and aarch64
Linux and macOS and uploads one tarball per target to
[GitHub Releases](https://github.com/GeoLang/geodukt/releases). The same tag
publishes `ghcr.io/geolang/geodukt`, which runs `geodukt serve --bind
0.0.0.0:8100`. To build from a checkout, run `cargo build --release -p geodukt-cli`.

```bash
# create my-pipeline/ with geodukt.toml, data/ and output/
geodukt init my-pipeline
cd my-pipeline
# the generated manifest reads data/input.geojson, which you supply

# check the manifest and print the execution order
geodukt validate

# print the execution order as a chain
geodukt graph

# run it
geodukt run

# start the REST server
geodukt serve --bind 127.0.0.1:8080

# write pipeline docs, markdown or html, to stdout or --output
geodukt docs --format markdown

# list sources, transforms and sinks added or removed since a git ref
geodukt diff --from HEAD~1
```

Every subcommand but `init` and `serve` reads `geodukt.toml` unless given
`--manifest`. Paths in a manifest resolve against the working directory.

## Pipeline Definition

```toml
# geodukt.toml
[project]
name = "city-analysis"
version = "0.1.0"

[[source]]
name = "parcels"
format = "geojson"
path = "data/parcels.geojson"

[[transform]]
name = "parcels_reprojected"
input = "parcels"
operation = "reproject"
from_crs = "EPSG:4326"
to_crs = "EPSG:3857"

[[transform]]
name = "clipped_parcels"
input = "parcels_reprojected"
operation = "clip"
min_x = -13639000.0
min_y = 4536000.0
max_x = -13630000.0
max_y = 4545000.0

[[sink]]
name = "output"
input = "clipped_parcels"
format = "geojson"
path = "output/parcels_clipped.geojson"
```

A source also accepts a `crs` field: `EPSG:<code>`, WKT, PROJJSON or a PROJ
string. Write WKT in a TOML literal string, `crs = '...'`, since it holds
double quotes. A CSV source reads its points in it, EPSG:4326 when it is
absent. A shapefile source reads in it, and in the CRS of its `.prj` when it
is absent. A GeoPackage source reads in it, and in the CRS of its layer when it
is absent. A GeoJSON source ignores it. It does not reproject, use a `reproject`
transform to change a CRS. `from_crs` and `to_crs` on `reproject` take the
same forms. A CRS without an EPSG code is shown by its name, in `/validate`
for example.

## Formats

`format` on a source or sink takes one of:

| format | aliases | reads | writes |
|--------|---------|-------|--------|
| `csv` | | yes | yes |
| `geojson` | | yes | yes |
| `geopackage` | `gpkg` | yes | yes |
| `shapefile` | `shp` | yes | yes |

GeoPackage sources and sinks take an optional `layer` naming the table. A source
without one reads the first feature table in the file. A sink without one writes
to `features`. A sink replaces its own layer in an existing GeoPackage and
keeps the other layers, so several sinks can write layers into one file. A file
that is not a GeoPackage fails the step, and a failed write leaves the file as
it was.

A layer name, and every property key a GeoPackage sink writes, can hold any
character except a double quote and a NUL, and cannot be empty. Such a name
fails the step before the file is opened, so rename it with `schema_map` first.
A source fails when its table or one of its columns has such a name.

A GeoPackage sink drops a property key that matches `fid` or `geom` in any ASCII
case, because the sink table already has those two columns, the primary key and
the geometry. The run still succeeds and the value is not written. Two property
keys that differ only by ASCII case, such as `Name` and `name`, fail the step,
because SQLite column names ignore ASCII case. Rename any of these with
`schema_map` first to keep them.

```toml
[[source]]
name = "parcels"
format = "geopackage"
path = "data/city.gpkg"
layer = "parcels"

[[sink]]
name = "centroids"
input = "parcels_centroids"
format = "geopackage"
path = "output/city.gpkg"
layer = "parcels_centroids"

[[sink]]
name = "export"
input = "parcels_centroids"
format = "shapefile"
path = "output/centroids.shp"
```

A feature keeps its id through every transform except `dissolve`, whose output
features have none. A `spatial_join` feature keeps the id of its `input`
feature.

What each format carries:

- **GeoJSON** holds any geometry type and is read in the CRS its `crs` member names, EPSG:4326 when it has none. A `crs` member that names no known CRS fails the read. A layer in another CRS is reprojected to EPSG:4326 on write. A feature's `id`, a string or a number, is read and written. An `id` of another type fails the read. A float that is NaN or infinite fails the write.
- **GeoPackage** round-trips geometry, attribute types (integer, float, text, null), and the CRS, as an EPSG code or, for a CRS without one, as the WKT in `gpkg_spatial_ref_sys`. A property key matching `fid` or `geom` in any ASCII case is dropped on write, and keys differing only by ASCII case fail the write. Writes go through [geoplumb](https://github.com/GeoLang/geoplumb), which adds an R-tree index. A collection without a CRS is written as EPSG:4326, and a float that is NaN or infinite fails the write. A boolean column is written as `BOOLEAN` and reads back as 0 or 1, and booleans mixed with numbers in one column are written as text. Reads go through geoplumb too. A layer whose `srs_id` has no row in `gpkg_spatial_ref_sys` fails the read unless the source has a `crs`, and a deprecated EPSG code is read as its replacement. A row with a NULL geometry is skipped on read, and a geometry that cannot be decoded fails the read naming its row. A blob column other than the geometry is left out. Text that is not UTF-8 and an infinite number fail the read. A feature's id is read from the layer's primary key. On write the ids become the `fid` when all of them are different whole numbers from 0 up, and a feature without an id gets an unused number. When any id is a string, negative, a fraction or repeated, every id is written to a column named `id` and the `fid` is the row's position, counted from 0. A feature with a different value in a property named `id` then fails the write. That column is an ordinary property when the layer is read again.
- **Shapefile** writes the .shp, .shx and .dbf files, plus a .prj in ESRI WKT1, as GDAL writes it, when the collection has a CRS. The format holds one geometry type per file, attribute names up to 10 bytes and field widths up to 254 bytes. A numeric column that holds a fraction is written with 8 decimal places. A collection that breaks any of those limits fails the run instead of being written with data lost. Reads go through geoplumb: a numeric column holding only whole numbers reads as integers, a logical column as booleans, and text is decoded in the encoding the .cpg or the .dbf header names. A record with a null shape is skipped. A .prj matching no EPSG code reads as a CRS without a code, and a read with neither a source `crs` nor a .prj fails. Feature ids are not written, and features read from a shapefile have none.
- **CSV** carries point geometry only, as a `lon,lat` pair followed by one column per property. Writing anything but a point fails the run. Reads go through geoplumb and take the first column named `lon`, `longitude` or `x` and the first named `lat`, `latitude` or `y`, in any case. A coordinate that is not a finite number fails the read. CSV stores no types, so a read infers one per cell: a string that looks like a number comes back as a number, `true`/`false` come back as strings, and an empty cell comes back as an empty string rather than null. Headers keep their case. Feature ids are not written, and features read from a CSV have none.

## REST API

`geodukt serve` exposes the pipeline over HTTP, for a UI or an agent that
composes manifests and checks them before running.

| method | path | purpose |
|--------|------|---------|
| GET | `/health` | status and version |
| GET | `/operations` | every operation and format a manifest may name |
| POST | `/validate` | parse and check a manifest, return the plan, run nothing |
| POST | `/run` | execute a manifest and record the run |
| GET | `/runs` | the recorded runs the caller may read |
| GET | `/runs/{id}` | one run, including the manifest it ran |
| GET | `/gp/catalog` | the operations exposed as single tools |
| POST | `/gp/{tool}` | run one operation over GeoJSON in the request body |
| POST | `/statistics` | OLS or GWR regression, or Moran's I, local Moran's I or Getis-Ord Gi* of one column |

| variable | meaning |
|----------|---------|
| `PLATFORM_JWT_SECRET` | HS256 secret shared with the other GeoLang services. Unset turns authentication off. The server refuses to start when it is blank or under 32 bytes. |
| `GEODUKT_RUNS_DB` | sqlite file for the run history. Unset means an in-memory history that a restart empties. |

### GET /operations

The catalog a manifest author works from. Both lists are built from the tables
the engine dispatches on.

```json
{
  "operations": [
    {
      "name": "simplify",
      "description": "Reduce vertex count with Douglas-Peucker",
      "parameters": [
        {"name": "epsilon", "param_type": "float", "required": true,
         "description": "Douglas-Peucker tolerance in CRS units, larger removes more vertices"}
      ]
    }
  ],
  "formats": [
    {"name": "geopackage", "aliases": ["gpkg"], "reads": true, "writes": true,
     "fields": ["path", "layer", "crs"], "description": "GeoPackage layer, keeps geometry, feature ids, attribute types, and the CRS, the crs from the source or else the layer's"}
  ]
}
```

`param_type` is one of `float`, `integer`, `string`, `table`, `array`, `any`.
`default` is the literal TOML value used when the parameter is absent.

A `required` parameter has no default, and the manifest has to supply it.
`geodukt validate`, `geodukt run`, `/validate` and `/run` all reject a transform
that leaves one out, naming the transform, the operation and what the parameter
is for:

```
transform 'wide' uses operation 'buffer' which cannot run: missing required
parameter 'distance' (Buffer distance in meters, negative to shrink a polygon)
```

Required: `buffer.distance`, `simplify.epsilon`, `reproject.to_crs`,
`filter.field`, `filter.equals`, `expression.expressions`, `spatial_join.join`,
and all four edges of `clip`. `schema_map` instead carries `requires_any`: it
needs at least one of `rename`, `drop` and `add`, and `check` at least one of
`not_empty`, `unique` and `min_area`.

`check` passes a layer through unchanged when every row keeps the rules, and
otherwise fails the run, so no sink behind it is written. The message lists the
rows of each broken rule, counted from 1:

```toml
[[transform]]
name = "checked"
input = "parcels_utm"
operation = "check"
not_empty = ["apn"]
unique = ["apn"]
min_area = 50.0
```

A cell with no value, null or only spaces is empty. `unique` leaves empty cells
out. `min_area` is in square units of the CRS and fails in a CRS in degrees.

`spatial_join` copies properties from the features of a second step, named by
`join`. The DAG treats that step as a second parent, so both inputs run before
the join. `join_type` is `intersects` by default, or `contains` or `within`, and
anything else fails the step. `contains` and `within` count a line or polygon that
runs along the edge of the containing polygon as inside, and fail when both
collections hold lines. Both collections have to be in the same CRS, so put a
`reproject` before the join when they are not.

`filter` compares numbers by value, so `equals = 5` matches 5 and 5.0, and
`equals = true` matches true and 1. A number never equals a text, so `equals = 5`
drops a feature with "5" or "n/a".

An `expression` column is `$area`, `$length`, `$num_vertices`, `$geom_type`,
`$prop.<column>`, or one of the measures or a `<column>` with a single `*`, `/`,
`+` or `-` and a number. A fixed text goes in single quotes, as in
`source = "'census'"`. Anything else is rejected, and so is a division by 0.
`$area` and `$length` are planar, in the units of the CRS, and fail when the CRS
is in degrees. Put a `reproject` to a CRS in meters before them, such as the UTM
zone of the data. EPSG:3857 stretches both away from the equator.

`dissolve` unions the polygons of a group and collects its lines and points into
a multi geometry. A group that mixes them becomes a geometry collection. The
`group_by` column keeps its value and type, and `count` is the number of features
in the group.

### POST /validate

Takes the same body as `/run`, `{"manifest": "<TOML>"}`. Touches no files and
records no run. Success returns the steps in the order the executor would run
them:

```json
{
  "project": "city",
  "version": "1.0.0",
  "steps": [
    {"name": "parcels", "kind": "source", "format": "gpkg", "path": "data/city.gpkg", "layer": "parcels"},
    {"name": "centers", "kind": "transform", "operation": "centroid", "input": "parcels", "params": {}},
    {"name": "out", "kind": "sink", "input": "centers", "format": "shp", "path": "out/centers.shp"}
  ]
}
```

Fields that do not apply to a step's kind are left out rather than sent as null.

A rejected manifest returns `{"kind": ..., "message": ...}`, where `kind` says
which part to fix:

| kind | status | meaning |
|------|--------|---------|
| `toml` | 400 | not valid TOML, or does not match the manifest schema |
| `graph` | 422 | unknown input, duplicate node name, or a cycle |
| `operation` | 422 | a transform names an operation that does not exist, leaves out a required parameter, or has an `expression` or `join_type` that cannot be read |
| `format` | 422 | a source or sink names a format geodukt cannot read or write |

### POST /run

Same body as `/validate`. Executes the manifest and records the attempt, whether
it succeeds or fails, so every run is retrievable from `/runs`.

Both outcomes return a run record, and `status` tells them apart:

```json
{"id": 1, "status": "Completed", "manifest_name": "city", "manifest": "<TOML>",
 "steps": [{"name": "parcels", "feature_count": 120, "status": "Completed"}],
 "started_at": "2026-08-12T09:14:02.417Z", "finished_at": "2026-08-12T09:14:05.902Z"}

{"id": 2, "status": {"Failed": "Execution error: sink error for 'out': csv carries point geometry as lon/lat columns, cannot write a Polygon, ..."},
 "manifest_name": "doomed", "manifest": "<TOML>",
 "steps": [{"name": "polys", "feature_count": 1, "status": "Completed"},
           {"name": "out", "feature_count": 0, "status": {"Failed": "sink error for 'out': ..."}},
           {"name": "report", "feature_count": 0, "status": "NotRun"}],
 "started_at": "2026-08-12T09:15:11.003Z", "finished_at": "2026-08-12T09:15:11.244Z"}
```

A run that `incremental` skipped is `"Completed"` with no steps and carries
`"skipped": true`. The field is absent otherwise.

A `"Completed"` record has `state_errors`, a list of texts, when `incremental.json`
or `lineage.json` could not be written. The field is absent otherwise.

`started_at` is read before the pipeline starts and `finished_at` when the record
is stored, both RFC 3339 in UTC. A record made with authentication on also
carries the caller's `sub`.

| outcome | status | body |
|---------|--------|------|
| ran to completion | 200 | run record, `status` is `"Completed"` |
| ran and failed | 422 | run record, `status` is `{"Failed": "<reason>"}` |
| invalid TOML, or a graph error | 400 | plain text, nothing recorded |
| a path outside the caller's directory, see [Caller directories](#caller-directories) | 403 | plain text naming the step, nothing recorded |
| caller directories configured and no verified caller | 401 | plain text, nothing recorded |
| a missing required parameter, or an `expression` or `join_type` that cannot be read | 422 | `{"kind": "operation", ...}` as from `/validate`, nothing recorded |
| the record could not be stored | 500 | plain text |

A failed run is 422 because the request was well formed and the work it
described could not be done, such as a missing input file or a geometry the sink
format cannot hold. Retrying it will not help. A failed record keeps its steps:
finished steps are `Completed` with their feature counts, the step that failed
carries its error, and steps the run never reached are `NotRun`.

### Authentication

With `PLATFORM_JWT_SECRET` set, `/run`, `/statistics` and every `/gp/*` route,
`/gp/catalog` included, accept either a platform JWT with the `editor` or `admin` role, or a
role-free tool JWT with `token_use: "tool"` and `scope: ["geodukt:run"]`. A tool
token never falls back to `role`. An empty or wrong scope array is 403. A tool
token with a missing, non-array or non-string scope claim or with a role is 401,
and so is an unknown `token_use`. A platform JWT with no string `role` is 401 on
every gated route, and so is any token with an empty `sub`, a `geolang_use` claim,
an `agora_use` claim, an `aud` claim or a `name` that is a number, boolean, array
or object. A `token_use`, `geolang_use` or `agora_use` claim of JSON null is 401
as well.

`/runs` and `/runs/{id}` need a platform JWT of any role:

| token | sees |
|-------|------|
| role `admin` | every caller's runs |
| any other role, known or not | only runs whose `sub` matches the token's |
| `token_use: "tool"` | nothing, 403 |
| missing, expired, or signed with another secret | nothing, 401 |

Someone else's run answers 404 rather than 403, so a caller cannot probe which
ids exist.

`/health`, `/operations` and `/validate` stay open, so a planner or an eval
harness can call them without a token. With the secret unset nothing is checked
and every caller sees every run.

### Caller directories

```bash
geodukt serve --bind 0.0.0.0:8100 --caller-root outputs --caller-root user_data
```

`--caller-root <DIR>` is repeatable. With at least one given, `/run` only
accepts a source or sink `path` that resolves inside `<DIR>/<caller directory>`
for one of the roots. A relative path resolves against the server's working
directory. The path is canonicalized, so `..`, an absolute path elsewhere, and a
symlink pointing out are all refused with 403 before anything is read or
written. A sink that does not exist yet is checked through its nearest existing
parent. A request with no verified caller is refused with 401, so the flag needs
`PLATFORM_JWT_SECRET` set. Every root must exist when the server starts.

```bash
geodukt serve --bind 0.0.0.0:8100 --caller-root outputs --shared-source-root natural_earth
```

`--shared-source-root <DIR>` is repeatable and needs `--caller-root`. A source
`path`, from any verified caller, may also resolve inside `<DIR>`. A sink there
is refused with 403, and so is a source that leaves `<DIR>` through `..` or a
symlink. Every file under `<DIR>` is readable by every caller. The server
does not start if `<DIR>` is missing, or if it contains or is inside a caller
root. A manifest has no setting for it.

A shapefile source reads its `.shx`, `.dbf`, `.prj` and `.cpg` from beside the
resolved `.shp`, and a shapefile sink writes its `.shx`, `.dbf` and `.prj`
there. A symlink at any of them fails the run with 422, and this also applies
without `--caller-root`.

The caller directory is the token's `sub` with every character outside
`A-Za-z0-9_-` replaced by `_`, cut to 64 characters, then `-` and the first 32
hex characters of the SHA-256 of the raw `sub`. geolang names its per-user
directories the same way.

`/validate` and the `/gp` tools open no files and are not checked. Without
`--caller-root` paths are used as given.

### GET /runs and GET /runs/{id}

`/runs` returns an array of run records, oldest first, and `/runs/{id}` returns
one, both in the shape `POST /run` returns. Neither takes a parameter.

`GEODUKT_RUNS_DB` names the sqlite file, which is created if missing. The server
needs write access to the file and its directory. Commits are not synced to disk
one by one (`synchronous = NORMAL`), so a run recorded just before a power loss
or OS crash can be missing afterwards. A crash of the server itself loses none.

### /gp tools

`GET /gp/catalog` lists the operations exposed as tools: `buffer`, `centroid`,
`clip`, `dissolve` and `simplify`, with the same parameter specs as
`/operations`. `POST /gp/{tool}` takes `{"input": <GeoJSON FeatureCollection or
Feature>, "params": {...}}` and returns `{"tool": ..., "feature_count": ..., "output":
<GeoJSON FeatureCollection>}`. Nothing is recorded.

### POST /statistics

Fits a regression or tests whether a column has clusters, with
[nubis](https://github.com/GeoLang/nubis). `method` is `ols`, `gwr`, `morans_i`,
`local_morans_i` or `getis_ord_gi_star`. The last three take one `value` column:

```json
{
  "method": "getis_ord_gi_star",
  "locations": { "coordinates": [[-82.29, 31.75], [-82.87, 31.29]], "distance": "great_circle" },
  "neighbours": { "nearest": 8 },
  "value": { "name": "PctBach", "numbers": [8.2, 6.4] }
}
```

`ols` and `gwr` take `dependent` and `explanatory` columns in place of `value`.
The body has one coordinate pair and one value per column and feature, null where
one is missing. The nubis README describes the request and the response. The response
has `columns`, each a name and one value per feature, and `report`.

- Up to 50,000 features, or 20,000 for `gwr`, and a 16 MB body. Over 16 MB is 413.
- `gwr` uses every core. A bandwidth search over 20,000 features and 10 columns took
  up to 64 seconds on 4 cores.
- A request that cannot be computed is 400 with the reason as text.
- One run at a time. A request that waits 60 seconds for its turn is 503.

## Execution

A run walks the DAG one wave at a time, a wave being the nodes whose inputs are
all ready. The head of a pipeline that
[geoplumb](https://github.com/GeoLang/geoplumb) can run goes onto a geoplumb pull
graph instead of the in-memory transforms: a source whose next operation is
`filter`, `schema_map`, `clip` or `expression` becomes a geoplumb source, those
operations become geoplumb elements, and the features come back at the first
node geoplumb cannot run, pulled over the whole extent. A feature comes back with
its source geometry, cut by the `clip` steps it went through, so a run keeps the
source collection in memory until it ends. An `expression` using `$area`, `$length`, `$num_vertices` or
`$geom_type` stays off geoplumb, because geoplumb splits features at tile seams.
Feature counts per step are the same either way. A source with no such operation
under it does not use geoplumb.

Both paths run the same geometry code. `clip` intersects polygons, cuts lines at
the boundary and drops points outside it on either path. Touching lines of one
multi-part feature stay separate parts, and touching polygons are merged.

## Crates

```
geodukt-core        DAG, wave scheduler, routing onto geoplumb
geodukt-transforms  spatial operations and the operation registry
geodukt-io          GeoJSON, GeoPackage, Shapefile and CSV readers and writers, geoplumb's for GeoPackage, shapefile and CSV reads, the GeoJSON CRS and GeoPackage writes
geodukt-server      REST API for validation, runs, /gp tools and statistics
geodukt-cli         the geodukt binary
```

## License

AGPL-3.0-or-later, see [LICENSE](../LICENSE).

Copyright (C) 2026 Grok Image Compression Inc.
