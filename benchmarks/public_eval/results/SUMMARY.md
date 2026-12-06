# Public Zero-Cost Retrieval & Engine Speed Evaluation (swebench-verified)

- **ripgraph:** `ripgraph 0.12.0` | **Tasks:** `80` | **Query Mode:** `keywords` | **Budget:** `2500` tokens | **Cloud LLM Cost:** `$0.00`

## Aggregate Localization Results

| System | Tasks | File Recall@1 | File Recall@5 | File Hit@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Median Tokens | Latency p50 | Latency p95 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `bm25_lexical` | 80 | 47.0% | 74.9% | 81.2% | 63.5% | 0.0% | 4668 | 4702 | 3.4 ms | 6.5 ms |
| `ripgraph_standalone` | 80 | 48.3% | 80.0% | 86.2% | 67.7% | 44.0% | 2385 | 2461 | 76.6 ms | 104.6 ms |
| `ripgraph_laya` | 80 | 46.7% | 78.8% | 85.0% | 66.2% | 44.0% | 2390 | 2464 | 76.5 ms | 3126.4 ms |

## Per-Repository Breakdown

| Repository | Tasks | System | File Recall@1 | File Recall@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Latency p50 |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `mwaskom/seaborn` | 2 | `bm25_lexical` | 75.0% | 100.0% | 100.0% | 0.0% | 4871 | 3.2 ms |
| `mwaskom/seaborn` | 2 | `ripgraph_standalone` | 50.0% | 100.0% | 75.0% | 25.0% | 2342 | 53.3 ms |
| `mwaskom/seaborn` | 2 | `ripgraph_laya` | 50.0% | 100.0% | 75.0% | 25.0% | 2342 | 53.6 ms |
| `pallets/flask` | 1 | `bm25_lexical` | 0.0% | 100.0% | 20.0% | 0.0% | 5406 | 1.6 ms |
| `pallets/flask` | 1 | `ripgraph_standalone` | 0.0% | 100.0% | 33.3% | 0.0% | 2460 | 41.4 ms |
| `pallets/flask` | 1 | `ripgraph_laya` | 0.0% | 100.0% | 33.3% | 0.0% | 2460 | 48.1 ms |
| `psf/requests` | 8 | `bm25_lexical` | 50.0% | 87.5% | 64.6% | 0.0% | 4783 | 1.8 ms |
| `psf/requests` | 8 | `ripgraph_standalone` | 37.5% | 100.0% | 66.7% | 87.5% | 2389 | 30.8 ms |
| `psf/requests` | 8 | `ripgraph_laya` | 37.5% | 100.0% | 66.7% | 87.5% | 2390 | 30.8 ms |
| `pydata/xarray` | 20 | `bm25_lexical` | 35.0% | 82.5% | 61.2% | 0.0% | 4308 | 5.1 ms |
| `pydata/xarray` | 20 | `ripgraph_standalone` | 42.5% | 80.0% | 67.9% | 51.0% | 2356 | 86.8 ms |
| `pydata/xarray` | 20 | `ripgraph_laya` | 37.5% | 80.0% | 65.4% | 51.0% | 2356 | 90.2 ms |
| `pylint-dev/pylint` | 10 | `bm25_lexical` | 47.5% | 64.2% | 66.7% | 0.0% | 4935 | 3.9 ms |
| `pylint-dev/pylint` | 10 | `ripgraph_standalone` | 28.3% | 63.3% | 58.3% | 42.6% | 2319 | 68.8 ms |
| `pylint-dev/pylint` | 10 | `ripgraph_laya` | 25.0% | 63.3% | 53.3% | 42.6% | 2357 | 71.0 ms |
| `pytest-dev/pytest` | 19 | `bm25_lexical` | 52.6% | 65.8% | 60.7% | 0.0% | 4562 | 2.3 ms |
| `pytest-dev/pytest` | 19 | `ripgraph_standalone` | 60.5% | 81.6% | 72.1% | 42.3% | 2416 | 72.4 ms |
| `pytest-dev/pytest` | 19 | `ripgraph_laya` | 60.5% | 76.3% | 71.1% | 42.3% | 2420 | 72.4 ms |
| `sphinx-doc/sphinx` | 20 | `bm25_lexical` | 51.7% | 72.5% | 65.0% | 0.0% | 4892 | 4.1 ms |
| `sphinx-doc/sphinx` | 20 | `ripgraph_standalone` | 59.2% | 75.8% | 69.3% | 26.0% | 2414 | 84.7 ms |
| `sphinx-doc/sphinx` | 20 | `ripgraph_laya` | 59.2% | 75.8% | 69.3% | 26.0% | 2414 | 87.2 ms |

## Tier 4 — Engine Indexing & Graph Analytics Speed

| Repository | Files | Symbols | Edges | Cold Index | Index DB | No-op Sync | `cycles` | `dead` | `arch --clusters` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `mwaskom/seaborn` | 156 | 2694 | 11509 | 811 ms | 7676.0 KB | 38 ms | 26 ms | 37 ms | 28 ms |
| `pallets/flask` | 88 | 1645 | 3413 | 504 ms | 2892.0 KB | 38 ms | 23 ms | 23 ms | 27 ms |
| `psf/requests` | 70 | 595 | 949 | 302 ms | 2168.0 KB | 21 ms | 14 ms | 15 ms | 15 ms |
| `pydata/xarray` | 161 | 5167 | 31913 | 1371 ms | 14744.0 KB | 55 ms | 38 ms | 56 ms | 45 ms |
| `pylint-dev/pylint` | 826 | 6578 | 9588 | 1814 ms | 10896.0 KB | 75 ms | 31 ms | 40 ms | 35 ms |
| `pytest-dev/pytest` | 257 | 5517 | 26238 | 1235 ms | 12776.0 KB | 59 ms | 36 ms | 50 ms | 46 ms |
| `sphinx-doc/sphinx` | 612 | 7983 | 23158 | 1948 ms | 19080.0 KB | 114 ms | 41 ms | 66 ms | 48 ms |
