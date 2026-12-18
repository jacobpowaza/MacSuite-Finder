# Search benchmarks

All numbers below were measured with the bundled benchmark on the machine described here.
They are not estimates. To reproduce them:

```sh
cargo run --release -p search --example bench -- --iters 40 --full     # tmpfs (/tmp)
cargo run --release -p search --example bench -- --iters 20 --sim 100000 --dir <folder on ext4>
```

The benchmark generates everything it uses (a synthetic file tree with realistic names, sizes and
dates, and a synthetic text corpus) in a new temporary folder and deletes it afterwards. It never
reads any of the user's own files.

**Machine**

- CPU: Intel(R) Core(TM) Ultra 5 235
- nproc: 14

**Caveats**

- Filesystem timings are warm-cache: the generated tree has just been written, so its dentries and
  inodes are in memory. Cold-cache numbers would need the page cache dropped, which needs root,
  so they were not measured. A first crawl of a home folder on a cold SSD will be slower.
- `rg` (ripgrep) and `fd` are not installed on this machine, so they are not compared. GNU `grep`
  and `find` are compared instead. The benchmark compares against `rg` and `fd` automatically
  when they are on `$PATH`.
- Throughput is CPU and memory throughput here: the corpus sits in the page cache, or in RAM on
  tmpfs.

## Targets

| target | measured (1,000,000 entries) | met |
|---|---|---|
| first results < 5 ms | first batch p50 0.36–4.17 ms over all 13 query types (slowest: glob `*.rs`) | yes |
| full query < 30 ms | p99 at most 25.5 ms (glob `*.rs`). Typical word queries: p50 2.5–4.1 ms | yes |
| snapshot load < 300 ms | 36.6 ms in memory (54 MB file). A service restart is searchable after 48.6 ms | yes |
| 60–100 bytes per entry | 75.4 B (simulated 1M), 67.0 B (real 1M crawl), 82–86 B (real 100k crawl) | yes |

## File-name index: queries on a simulated 1,000,000-entry index

These numbers come from an in-memory index of 1,000,000 synthetic entries (52,304 folders, at most
12 levels deep). Building it took 257 ms on one thread. Each query was run 40 times after one
warm-up run. "First batch" is the time until the first ranked batch is delivered. Above 200k
entries, a provisional batch from the first eighth of the index is sent before the full ranking.
Results are capped at 2,000 ranked hits.

- index memory: 75.4 MB, **75.4 bytes/entry**
- snapshot: 54.0 MB, save 21.2 ms, load (warm page cache) p50 36.6 ms, max 37.6 ms

| query | mode | matches | first batch p50 | p50 | p95 | p99 |
|---|---|---:|---:|---:|---:|---:|
| substring, 2 chars `re` | Substring | 122517 | 1.11 ms | 9.92 ms | 11.1 ms | 11.2 ms |
| substring word `report` | Substring | 20948 | 0.69 ms | 4.08 ms | 4.37 ms | 4.42 ms |
| two words `budget report` | Substring | 251 | 0.59 ms | 2.77 ms | 3.04 ms | 3.16 ms |
| exact-ish name `main.rs` | Substring | 208 | 0.53 ms | 2.60 ms | 2.98 ms | 3.23 ms |
| fuzzy `bdgrpt` | Fuzzy | 258 | 0.66 ms | 3.25 ms | 3.93 ms | 4.49 ms |
| glob `*.rs` | Substring | 31629 | 4.17 ms | 21.8 ms | 24.7 ms | 25.5 ms |
| regex `/^img_\d{3}5/` | Substring | 15972 | 2.55 ms | 15.0 ms | 17.5 ms | 17.7 ms |
| path term `project/report` | Substring | 299 | 3.61 ms | 19.1 ms | 20.8 ms | 20.9 ms |
| kind + size `kind:image size:>1mb` | Substring | 12511 | 0.36 ms | 1.94 ms | 2.27 ms | 2.49 ms |
| ext + date `ext:pdf modified:thisyear` | Substring | 5930 | 0.37 ms | 1.94 ms | 2.33 ms | 2.71 ms |
| in: folder name `in:project notes` | Substring | 1307 | 0.72 ms | 3.50 ms | 4.02 ms | 4.48 ms |
| OR + negation `invoice \| receipt -ext:pdf` | Substring | 41340 | 1.34 ms | 8.46 ms | 9.73 ms | 12.7 ms |
| no match `zzqqxxjj` | Substring | 0 | 2.41 ms | 2.41 ms | 2.75 ms | 3.14 ms |

Globs, regexes and path terms are slower than plain words. Globs and regexes run a regex over
every name instead of the memchr-based substring search. A path term (one containing `/`) has to
rebuild and case-fold each entry's full path from the parent chain, because the match can fall
anywhere in the path.

## Crawl, restart and live search: real files

The benchmark used real files written to disk: empty or sparse files with synthetic names, about
1 folder for every 12 files. The crawler used 7 threads (the default: half the CPUs, capped at 8).

### 100,000 entries on tmpfs (`/tmp`)

- crawl, normal priority: **103.2 ms** (969k entries/s), index 82.3 bytes/entry
- crawl, idle priority (default: nice 19, idle I/O class): **104.2 ms** (960k entries/s)
- restart from snapshot (5.8 MB): searchable after **8.74 ms**. Reconciliation (a stat of every
  folder to find changes made while the app was closed) finished after 89.2 ms.
- query `report` through the service API (2,000 hits with full paths delivered): p50 1.05 ms,
  p95 1.73 ms
- `find <tree> -iname '*report*'` (best of 3): 71.7 ms
- live, non-indexed search `report` over the same tree (parallel walk): 15.4 ms (2,000 hits)

### 100,000 entries on ext4 (NVMe)

- crawl, normal priority: **103.0 ms** (970k entries/s), index 86.3 bytes/entry
- crawl, idle priority: **103.8 ms** (964k entries/s)
- restart from snapshot: searchable after **6.58 ms**, reconciled after 87.3 ms
- service query `report`: p50 1.12 ms, p95 4.91 ms
- `find <tree> -iname '*report*'` (best of 3): 66.9 ms
- live search `report`: 17.3 ms

### 1,000,000 entries on tmpfs (`--full`)

- crawl, normal priority: **718.0 ms** (1.39M entries/s), index **67.0 bytes/entry**
- crawl, idle priority: **748.2 ms** (1.34M entries/s)
- restart from snapshot (54.1 MB): searchable after **48.6 ms**, reconciled after 563.3 ms
- service query `report` (2,000 hits delivered): p50 4.37 ms, p95 4.85 ms
- `find <tree> -iname '*report*'` (best of 3): 670.0 ms
- live search `report`: 120.6 ms

## Full-text search: 256 MB synthetic text corpus

The corpus has 4,096 files of 64 KiB each, made of random English words. A rare token appears in
about 0.005% of lines. The page cache is warm. Times are the best of 3 runs through
`SearchService::grep_blocking`, and include walking the folder, searching, and collecting results
with 2 lines of context.

### tmpfs

| search | matches | files / MB read | time | throughput |
|---|---:|---:|---:|---:|
| literal, rare (`zanzibar_needle`) | 183 | 4096 / 269 | 8.84 ms | 30400 MB/s |
| literal, case-insensitive (`Zanzibar_Needle`) | 183 | 4096 / 269 | 9.50 ms | 28259 MB/s |
| literal, common (`budget report`) | 7279 | 4096 / 269 | 10.1 ms | 26632 MB/s |
| regex (`\bcache\w*\s+query\b`) | 7498 | 4096 / 269 | 22.2 ms | 12108 MB/s |
| whole word (`plan`) | 530529 | 4096 / 269 | 50.5 ms | 5314 MB/s |
| `grep -rF zanzibar_needle` | | | 127.8 ms | 2101 MB/s |
| `grep -riF Zanzibar_Needle` | | | 40.8 ms | 6583 MB/s |

### ext4 (NVMe, warm page cache)

| search | matches | files / MB read | time | throughput |
|---|---:|---:|---:|---:|
| literal, rare (`zanzibar_needle`) | 183 | 4096 / 269 | 8.94 ms | 30041 MB/s |
| literal, case-insensitive (`Zanzibar_Needle`) | 183 | 4096 / 269 | 10.6 ms | 25253 MB/s |
| literal, common (`budget report`) | 7279 | 4096 / 269 | 10.8 ms | 24801 MB/s |
| regex (`\bcache\w*\s+query\b`) | 7498 | 4096 / 269 | 20.4 ms | 13159 MB/s |
| whole word (`plan`) | 530529 | 4096 / 269 | 58.3 ms | 4607 MB/s |
| `grep -rF zanzibar_needle` | | | 118.6 ms | 2265 MB/s |
| `grep -riF Zanzibar_Needle` | | | 29.3 ms | 9153 MB/s |

GNU grep is single-threaded, while the search engine uses all cores through a parallel walk and
ripgrep's searcher. The comparison shows end-to-end time, not per-core efficiency. The whole-word
row is slow because of its 530k matches, each with context lines, not because of the scan.

### Content index (trigram)

- build at normal priority: 2.17 s for 4,096 files (124 MB/s of text). Index memory: 4.1 MB.
  This is 1.5% of the corpus, because random words from a 70-word vocabulary produce few
  distinct trigrams. Real text produces more distinct trigrams.
- grep with the content index, rare literal `zanzibar_needle`: p50 **1.17 ms**. Only the 181
  candidate files were opened and checked (the scan above took 8.84 ms).
- grep with the content index, common literal `budget report`: p50 14.3 ms. Every file is a
  candidate, so the index cannot narrow the search, and this is no faster than a scan.
