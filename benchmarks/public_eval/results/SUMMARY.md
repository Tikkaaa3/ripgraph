# Public Zero-Cost Retrieval & Engine Speed Evaluation (swebench-verified)

- **ripgraph:** `ripgraph 0.11.0` | **Tasks:** `25` | **Query Mode:** `keywords` | **Budget:** `2500` tokens | **Cloud LLM Cost:** `$0.00`

## Aggregate Localization Results

| System | Tasks | File Recall@1 | File Recall@5 | File Hit@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Median Tokens | Latency p50 | Latency p95 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `bm25_lexical` | 25 | 48.0% | 76.0% | 76.0% | 59.6% | 0.0% | 4673 | 4717 | 1.5 ms | 2.9 ms |
| `ripgraph_standalone` | 25 | 44.0% | 76.0% | 76.0% | 57.0% | 40.7% | 2405 | 2474 | 69.3 ms | 103.7 ms |

## Per-Repository Breakdown

| Repository | Tasks | System | File Recall@1 | File Recall@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Latency p50 |
| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `mwaskom/seaborn` | 2 | `bm25_lexical` | 75.0% | 100.0% | 100.0% | 0.0% | 4871 | 1.8 ms |
| `mwaskom/seaborn` | 2 | `ripgraph_standalone` | 50.0% | 50.0% | 50.0% | 50.0% | 2476 | 51.7 ms |
| `pallets/flask` | 1 | `bm25_lexical` | 0.0% | 100.0% | 20.0% | 0.0% | 5406 | 1.4 ms |
| `pallets/flask` | 1 | `ripgraph_standalone` | 100.0% | 100.0% | 100.0% | 0.0% | 2474 | 33.8 ms |
| `psf/requests` | 8 | `bm25_lexical` | 50.0% | 87.5% | 64.6% | 0.0% | 4783 | 1.2 ms |
| `psf/requests` | 8 | `ripgraph_standalone` | 50.0% | 100.0% | 68.8% | 62.5% | 2425 | 26.3 ms |
| `pytest-dev/pytest` | 14 | `bm25_lexical` | 46.4% | 64.3% | 53.8% | 0.0% | 4529 | 1.6 ms |
| `pytest-dev/pytest` | 14 | `ripgraph_standalone` | 35.7% | 64.3% | 48.2% | 29.8% | 2379 | 80.8 ms |

## Tier 4 — Engine Indexing & Graph Analytics Speed

| Repository | Files | Symbols | Edges | Cold Index | Index DB | No-op Sync | `cycles` | `dead` | `arch --clusters` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `mwaskom/seaborn` | 156 | 2694 | 11509 | 619 ms | 5952.0 KB | 40 ms | 27 ms | 39 ms | 31 ms |
| `pallets/flask` | 88 | 1645 | 3413 | 456 ms | 2260.0 KB | 29 ms | 16 ms | 22 ms | 22 ms |
| `psf/requests` | 70 | 595 | 949 | 248 ms | 952.0 KB | 22 ms | 14 ms | 14 ms | 14 ms |
| `pytest-dev/pytest` | 257 | 5517 | 26238 | 954 ms | 10924.0 KB | 61 ms | 40 ms | 48 ms | 45 ms |
