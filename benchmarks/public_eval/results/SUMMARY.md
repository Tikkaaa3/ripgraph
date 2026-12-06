# Public Zero-Cost Retrieval & Engine Speed Evaluation (swebench-verified)

- **ripgraph:** `ripgraph 0.12.0` | **Tasks:** `80` | **Query Mode:** `keywords` | **Budget:** `2500` tokens | **Cloud LLM Cost:** `$0.00`

## Aggregate Localization Results

| System | Tasks | File Recall@1 | File Recall@5 | File Hit@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Median Tokens | Latency p50 | Latency p95 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `bm25_lexical` | 80 | 47.0% | 74.9% | 81.2% | 63.5% | 0.0% | 4668 | 4702 | 3.0 ms | 6.0 ms |
| `ripgraph_standalone` | 80 | 47.9% | 76.4% | 82.5% | 66.6% | 43.4% | 2355 | 2465 | 98.5 ms | 140.7 ms |
| `ripgraph_laya` | 80 | 46.8% | 76.0% | 81.2% | 66.0% | 43.6% | 2357 | 2470 | 97.4 ms | 3095.7 ms |

## Per-Repository Breakdown

| Repository | Tasks | System | File Recall@1 | File Recall@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Latency p50 |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `mwaskom/seaborn` | 2 | `bm25_lexical` | 75.0% | 100.0% | 100.0% | 0.0% | 4871 | 2.0 ms |
| `mwaskom/seaborn` | 2 | `ripgraph_standalone` | 75.0% | 100.0% | 100.0% | 25.0% | 2334 | 53.8 ms |
| `mwaskom/seaborn` | 2 | `ripgraph_laya` | 75.0% | 100.0% | 100.0% | 25.0% | 2334 | 53.3 ms |
| `pallets/flask` | 1 | `bm25_lexical` | 0.0% | 100.0% | 20.0% | 0.0% | 5406 | 1.0 ms |
| `pallets/flask` | 1 | `ripgraph_standalone` | 0.0% | 100.0% | 25.0% | 100.0% | 2475 | 34.5 ms |
| `pallets/flask` | 1 | `ripgraph_laya` | 0.0% | 100.0% | 25.0% | 100.0% | 2475 | 32.7 ms |
| `psf/requests` | 8 | `bm25_lexical` | 50.0% | 87.5% | 64.6% | 0.0% | 4783 | 1.1 ms |
| `psf/requests` | 8 | `ripgraph_standalone` | 37.5% | 100.0% | 68.8% | 62.5% | 2325 | 28.1 ms |
| `psf/requests` | 8 | `ripgraph_laya` | 37.5% | 100.0% | 68.8% | 62.5% | 2325 | 27.6 ms |
| `pydata/xarray` | 20 | `bm25_lexical` | 35.0% | 82.5% | 61.2% | 0.0% | 4308 | 4.7 ms |
| `pydata/xarray` | 20 | `ripgraph_standalone` | 37.5% | 67.5% | 58.8% | 50.0% | 2323 | 100.4 ms |
| `pydata/xarray` | 20 | `ripgraph_laya` | 37.5% | 67.5% | 58.8% | 50.0% | 2323 | 97.3 ms |
| `pylint-dev/pylint` | 10 | `bm25_lexical` | 47.5% | 64.2% | 66.7% | 0.0% | 4935 | 4.2 ms |
| `pylint-dev/pylint` | 10 | `ripgraph_standalone` | 30.0% | 65.8% | 60.3% | 44.8% | 2346 | 119.6 ms |
| `pylint-dev/pylint` | 10 | `ripgraph_laya` | 20.8% | 63.3% | 55.8% | 44.8% | 2387 | 1494.5 ms |
| `pytest-dev/pytest` | 19 | `bm25_lexical` | 52.6% | 65.8% | 60.7% | 0.0% | 4562 | 1.6 ms |
| `pytest-dev/pytest` | 19 | `ripgraph_standalone` | 60.5% | 76.3% | 69.7% | 35.7% | 2383 | 82.2 ms |
| `pytest-dev/pytest` | 19 | `ripgraph_laya` | 60.5% | 76.3% | 69.7% | 35.7% | 2368 | 83.5 ms |
| `sphinx-doc/sphinx` | 20 | `bm25_lexical` | 51.7% | 72.5% | 65.0% | 0.0% | 4892 | 4.1 ms |
| `sphinx-doc/sphinx` | 20 | `ripgraph_standalone` | 59.2% | 77.5% | 72.5% | 35.0% | 2371 | 113.6 ms |
| `sphinx-doc/sphinx` | 20 | `ripgraph_laya` | 59.2% | 77.5% | 72.5% | 35.7% | 2375 | 121.1 ms |

## Tier 4 — Engine Indexing & Graph Analytics Speed

| Repository | Files | Symbols | Edges | Cold Index | Index DB | No-op Sync | `cycles` | `dead` | `arch --clusters` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `mwaskom/seaborn` | 156 | 2694 | 11509 | 682 ms | 7680.0 KB | 37 ms | 24 ms | 34 ms | 36 ms |
| `pallets/flask` | 88 | 1645 | 3413 | 275 ms | 2884.0 KB | 28 ms | 16 ms | 17 ms | 18 ms |
| `psf/requests` | 70 | 595 | 949 | 287 ms | 2168.0 KB | 21 ms | 14 ms | 17 ms | 14 ms |
| `pydata/xarray` | 161 | 5167 | 31913 | 1126 ms | 14748.0 KB | 52 ms | 36 ms | 60 ms | 47 ms |
| `pylint-dev/pylint` | 826 | 6578 | 9588 | 1190 ms | 10896.0 KB | 71 ms | 30 ms | 39 ms | 34 ms |
| `pytest-dev/pytest` | 257 | 5517 | 26238 | 1047 ms | 12792.0 KB | 64 ms | 36 ms | 50 ms | 45 ms |
| `sphinx-doc/sphinx` | 612 | 7983 | 23158 | 2234 ms | 19084.0 KB | 116 ms | 41 ms | 62 ms | 48 ms |
