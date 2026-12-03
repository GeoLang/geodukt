# Geodukt

[![CI](https://github.com/GeoLang/geodukt/actions/workflows/ci.yml/badge.svg)](https://github.com/GeoLang/geodukt/actions)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE)

Geodukt runs geospatial ETL pipelines from a TOML manifest. It orders sources,
transforms and sinks by dependency and reads and writes GeoJSON, GeoPackage,
Shapefile and CSV. Pipelines can run from the CLI or over HTTP.

## Quick Start

Install a binary from [GitHub Releases](https://github.com/GeoLang/geodukt/releases)
or run `cargo install --path crates/geodukt-cli` from a checkout.

```sh
geodukt init my-pipeline
cd my-pipeline
cat > data/input.geojson <<'EOF'
{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"parcel"},"geometry":{"type":"Polygon","coordinates":[[[0,0],[2,0],[2,2],[0,2],[0,0]]]}}]}
EOF
geodukt validate
geodukt run
```

The generated pipeline takes the polygon's centroid. Open
`output/result.geojson` to see a point at `[1, 1]`.

## Documentation

- [Pipeline definitions](docs/reference.md#pipeline-definition) and [formats](docs/reference.md#formats)
- [REST API](docs/reference.md#rest-api) and [authentication](docs/reference.md#authentication)
- [Execution and provenance](docs/reference.md#execution)
- [GitHub Pages](https://geolang.github.io/geodukt/)

## License

AGPL-3.0-or-later, see [LICENSE](LICENSE).

Copyright (C) 2026 Grok Image Compression Inc.
