# Span-level citation, provenance and anchoring for LLM-generated text (state as of 2026-12-21)

All URLs were retrieved on 2026-12-21. Each finding is tagged with how it was confirmed:

- **[read]**: I opened the primary page and read the claim there.
- **[snippet]**: the claim comes from a search-result summary of that page. The page itself was not opened, or could not be (paywall, binary PDF). Treat it as less certain.

"The design" below means TuskDB’s [citation model](../../01%20TuskDB%20design%20overview.md#creating-a-citation). It includes quote matching against a specific representation of a source revision, W3C-style multi-selector anchors, re-anchoring to exact/fuzzy/orphaned on a new revision, and stale marking when the normalized text of the citing block changes. The writer supplies its ID and UTF-8 byte range. Paragraphs are the Markdown adapter’s convention.

## 1. Anthropic Citations API and search-result blocks

### Takeaway
Anthropic's Citations feature guarantees that every citation is a valid pointer into the supplied documents, because the model picks pre-chunked units and the API extracts the text. It does not check that the passage supports the claim, and it is request-scoped: there is no stored anchor, no revision pinning and no re-anchoring. PDF citations come back as page ranges only, which is coarser than the design's page+bbox and text-position selectors.

### Cited Findings

**Granularity and location types**
- Plain text documents are chunked into sentences and cited by 0-indexed character indices. PDFs are chunked into sentences and cited by 1-indexed page numbers. Custom content documents get no further chunking and are cited by 0-indexed block indices. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- Chunking "defines the minimum granularity of possible citations"; the model can cite one sentence or chain consecutive sentences. For finer or different units (bullets, transcripts) the developer supplies custom content blocks. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- `search_result` blocks (for RAG) return `search_result_location` with `search_result_index`, `start_block_index`, `end_block_index` (exclusive) and `cited_text`. "The text block is the minimal citable unit: Claude cites whole blocks, not substrings within a block." [read] — [Search results docs](https://platform.claude.com/docs/en/build-with-claude/search-results)

**Guarantee and mechanism**
- "Because the API parses citations into the response formats … and extracts `cited_text` directly, citations are guaranteed to contain valid pointers to the provided documents." [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- "Internally, the model outputs citations in a standardized format, and those citations are then parsed into cited text and document location indices." `cited_text` does not count toward output tokens, nor toward input tokens when passed back. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- The docs say Anthropic's evaluations found the feature "significantly more likely to cite the most relevant quotes" than prompt-based approaches. No number is given on the docs page. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- The launch post claims recall accuracy "up to 15%" higher than most custom implementations (footnoted as an internal estimate). It also reports that the customer Endex cut source hallucinations and formatting issues from 10% to 0%. The post says cited text "will reference source documents to minimize hallucinations" and gives no formal guarantee. [read] — [Introducing Citations](https://claude.com/blog/introducing-citations-api)
- Launch date conflict: the blog page currently displays "June 23, 2025" with a Bedrock update note dated June 30, 2025 [read] — [Introducing Citations](https://claude.com/blog/introducing-citations-api). The release notes date the feature to January 23, 2025 [snippet] — [Release notes](https://platform.claude.com/docs/en/release-notes/overview). The launch models named in the post (Claude 3.5 Sonnet and 3.5 Haiku) fit the January date.

**Limits**
- The docs do not guarantee that a claim carries a citation: when parsing fielded output you must "check that each field has a value and at least one citation. The API doesn't guarantee either." [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- Text only: "Claude can cite text but not images", so a scanned PDF with no extractable text cannot be cited. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- Citations cannot be combined with structured outputs (400 error). A request cannot mix citation-enabled and citation-disabled documents. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- Search results hold text only, and citation enablement is all-or-nothing across the search results in a request. [read] — [Search results docs](https://platform.claude.com/docs/en/build-with-claude/search-results)
- Sentence splitting failed on Chinese text in an independent test: the API cited passages averaging about 800 tokens until the authors pre-segmented the text. [read] — [SelfCite, arXiv 2502.09604 Appendix D](https://arxiv.org/html/2502.09604)

**Independent measurement**
- On LongBench-Cite, the Claude Citations API with claude-3-5-sonnet-20241022 scored citation F1 81.3 with an average citation length of 88.8 tokens. Per dataset: LongBench-Chat 67.8, MultiFieldQA 84.9, HotpotQA 72.9, DuReader 93.2, GovReport 87.7. Prompted baselines scored 65.6 (GPT-4o) and 67.2 (Claude-3-sonnet). The judge was GPT-4o. This is the only independent precision/recall-type number I found for the API, and it dates from early 2025. [read] — [SelfCite, arXiv 2502.09604](https://arxiv.org/html/2502.09604)

**Changes through 2026**
- Status is "stable" on the Claude API, Bedrock, Google Cloud and Microsoft Foundry, and the docs say all active models support citations. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)
- API version 2026-10-21: a user-message `text` block with a non-empty `citations` array (including inside `search_result` blocks) now returns a 400. Citations on assistant text blocks and the `"citations": {"enabled": true}` setting are unchanged. [read] — [Migration guide](https://platform.claude.com/docs/en/api/migration-2026-10-21)
- May 2026: web search results gained fuller SEC filing coverage for citation-backed research. No 2026 release note changes citation granularity. [snippet] — [Release notes](https://platform.claude.com/docs/en/release-notes/overview)
- Web search citations cap `cited_text` at 150 characters. [snippet, third-party] — [webcite.co comparison](https://webcite.co/blog/citation-api-comparison-guide/)

### Inferences
- The design's "quote must exist in the source" check gives the same class of guarantee as Anthropic's "valid pointers". Anthropic gets it by construction (the model selects indices and the API copies the text). The design gets it by verifying after the fact, which works with any model but needs normalisation and can reject faithful quotes (see section 7).
- Neither system checks support. The design's stated limit ("exists, not supports") is the same limit the vendor feature has.
- The design goes beyond the Anthropic API in three ways the API does not attempt: PDF location finer than a page range, persistence against a pinned revision, and lifecycle handling (re-anchor, stale).
- The Anthropic docs' own warning that a citation is not guaranteed per claim is a coverage gap. A quote-exists check on citations that are present does not detect paragraphs with no citation at all.

### Gaps
- Anthropic publishes no implementation detail beyond "standardized format, then parsed", and no precision/recall figures apart from the launch post's "up to 15%" internal estimate.
- I found no independent benchmark of the Citations API on 2026 models.
- I did not confirm the 150-character cap for web search citations in a primary source.

## 2. Equivalent features from other vendors and open-source frameworks

### Takeaway
As of December 2026, no mainstream vendor API returns a verified character span inside the source for uploaded-file RAG, other than Anthropic's plain-text mode. OpenAI gives a file ID and an insertion index, Gemini gives answer-segment-to-chunk mappings with an optional page number, Cohere gives answer spans mapped to whole documents, and Perplexity gives URLs. Open-source frameworks leave quote verification to the developer, where it is a common but hand-rolled pattern.

### Cited Findings

**OpenAI**
- The Responses API `file_citation` annotation has four fields: `type`, `index`, `file_id`, `filename`. The example shows no quote, span or page of the source. [read] — [File search guide](https://developers.openai.com/api/docs/guides/tools-file-search)
- Retrieved chunk text is opt-in through `include: ["file_search_call.results"]`. The guide makes no statement on citation accuracy. File limits are 512 MB and 5,000,000 tokens per file. [read] — [File search guide](https://developers.openai.com/api/docs/guides/tools-file-search)
- No documented link ties a `file_citation` annotation to a specific entry in `results`. A March 2025 community thread asks how to recover the passage behind a citation. [snippet] — [OpenAI community thread](https://community.openai.com/t/how-do-you-find-the-used-bit-of-text-with-file-search/1151276)
- The older Assistants message-annotation schema had a `quote` field alongside `start_index`/`end_index`; the Responses annotation does not. [snippet] — [Third-party client docs](https://hexdocs.pm/oapi_open_ai/OpenAi.Message.Delta.Content.Text.Annotations.FileCitation.html)

**Google Gemini and NotebookLM**
- `groundingSupports` entries pair a `segment` of the answer (`startIndex`, `endIndex`, `text`) with `groundingChunkIndices`. Offsets are in bytes, start inclusive and end exclusive. [snippet of official docs] — [Grounding with Google Search](https://ai.google.dev/gemini-api/docs/generate-content/google-search), [GroundingMetadata reference](https://docs.cloud.google.com/gemini-enterprise-agent-platform/reference/rest/v1beta1/GroundingMetadata)
- File Search grounding chunks carry `retrieved_context` with an optional `page_number` for paged formats, not guaranteed on every response. In the newer Interactions API a `file_citation` annotation holds `file_name`, `page_number` and `source`. [snippet of official docs] — [File Search (generateContent)](https://ai.google.dev/gemini-api/docs/generate-content/file-search), [File Search (Interactions)](https://ai.google.dev/gemini-api/docs/interactions/file-search)
- Page-level citations arrived with the multimodal File Search update (about May 2026 by result age). [snippet] — [Google blog](https://blog.google/innovation-and-ai/technology/developers-tools/expanded-gemini-api-file-search-multimodal-rag/)
- Developer-forum reports: page-number citation missing on Gemini 3.5 Flash; `grounding_supports` indexing only one or two chunks. [snippet] — [Forum thread 1](https://discuss.ai.google.dev/t/file-search-tool-page-number-citation-doesnt-work-with-gemini-3-5-flash/146786), [Forum thread 2](https://discuss.ai.google.dev/t/investigating-undocumented-file-search-retrieval-limits-that-cap-grounding-at-5-chunks-2-3-documents-per-query/112877)
- NotebookLM (renamed Gemini Notebook on 16 July 2026, per third-party guides): Google's help text describes a citation as a verbatim block of text or images from the user's source; hover shows the quoted text and click scrolls the source viewer to it. [snippet; the help page did not render when fetched] — [NotebookLM Help](https://support.google.com/notebooklm/answer/14276569?hl=en)
- In a journalism study on a 300-document corpus, 2 of 15 NotebookLM responses (13%) contained hallucinations, against 6 of 15 for ChatGPT and 4 of 10 for Gemini. Errors were mostly unsupported characterisations of sources, not invented facts. The sample is small. [snippet] — [Hagar, Agustianto, Diakopoulos 2025](https://cplusj2025.com/wp-content/uploads/2025/12/Not-wrong-but-untrue-LLM-Overconfidence.pdf)

**Cohere**
- Each citation has `start`, `end`, `text` and `sources`. `start`/`end` index into the model's response text, not into the source document; sources are identified by document ID with the document's fields. [read] — [Cohere RAG citations](https://docs.cohere.com/docs/rag-citations)
- Two modes: "accurate" (default; citations produced after the full answer) and "fast" (inline, slightly lower precision). The page makes no verification or correctness guarantee. Examples use `command-r-08-2024` and `command-a-plus-05-2026`. [read] — [Cohere RAG citations](https://docs.cohere.com/docs/rag-citations)

**Perplexity**
- Sonar returns `citations` as bare URL strings and `search_results` with `title`, `url`, `date` and optionally a `snippet`. Attribution is URL-level through numbered markers; no passage offsets. [snippet] — [Perplexity OpenAI-compatibility docs](https://docs.perplexity.ai/docs/sonar/openai-compatibility)

**Open-source frameworks**
- LlamaIndex `CitationQueryEngine` re-splits retrieved nodes into citation chunks (default `citation_chunk_size` 512, overlap 20), labels them "Source N:" and prompts the model for numbered references. Granularity is the chunk; nothing verifies the reference. [snippet of official docs] — [LlamaIndex API reference](https://docs.llamaindex.ai/en/stable/api_reference/query_engine/citation/), [example](https://docs.llamaindex.ai/en/stable/examples/query_engine/citation_query_engine/)
- LangChain: third-party tutorials show the common pattern of a structured-output schema with a verbatim-quote field, followed by a deterministic substring check and a retry loop. I did not retrieve the official LangChain how-to. [snippet] — [C# Corner LangGraph tutorial](https://www.c-sharpcorner.com/article/citation-grounding-for-compliance-heavy-industries-using-langgraph/), [DEV post](https://dev.to/satyamyadavaiml/your-rag-agent-cites-sources-check-that-the-quotes-are-real-10c)
- Vectara returns markdown-style citations to retrieved results plus a calibrated 0–1 Factual Consistency Score (HHEM-based) for the generated summary. This is a response-level support score, not a per-citation span check. [snippet] — [Vectara query API](https://docs.vectara.com/docs/rest-api/query-corpus), [Hallucination evaluation](https://docs.vectara.com/docs/hallucination-and-evaluation/hallucination-evaluation)
- Reducto Extract attaches a `bbox` (`left`, `top`, `width`, `height`, `page`, `original_page`, fractions of the page) and a confidence to each extracted field. [snippet] — [Reducto citations docs](https://docs.reducto.ai/configs/extract/citations)

### Inferences
- A verified quote plus a character/bbox location in the source is finer and stronger than what OpenAI, Gemini, Cohere and Perplexity return through their public APIs. On granularity alone the design is at or ahead of vendor practice.
- "Model emits a verbatim quote, code checks it is a substring" is standard practice among RAG builders in 2025–2026. The design's check is not novel; packaging it as the only way to create a link is a design choice, not a research advance.
- Vectara's score and NotebookLM's reported error pattern point at the same missing layer: support checking, which the design does not do.
- None of these products documents persistence of citations across source versions. They answer one request against one snapshot.

### Gaps
- I could not read Google's NotebookLM help text directly, and Google publishes no description of how NotebookLM selects or validates cited passages.
- OpenAI's default chunking parameters and any accuracy figures were not on the page I read.
- I did not retrieve the official LangChain citations how-to or Perplexity's full API reference.

## 3. Research on attributed generation and citation verification

### Takeaway
The research frontier has moved from "is there a citation" to "does the cited span support the claim" (correctness) and "did the model actually use it" (faithfulness). Measured support failures remain large even when pointers are valid. A quote-exists check sits below this frontier: it removes fabricated quotes but none of the unsupported-claim or post-rationalised-citation failures.

### Cited Findings

**Benchmarks and numbers**
- ALCE (Gao et al. 2023) scores citation recall (cited passages entail the sentence) and precision (each citation helps support it) with an NLI model; a 2026 paper still uses it. Baseline citation F1 reported there: ChatGPT 73.1 (ASQA) and 50.5 (ELI5); GPT-4 71.9 and 46.9. [snippet] — [FineRef, arXiv 2602.18437](https://arxiv.org/pdf/2602.18437)
- I found no 2025–2026 ALCE leaderboard for frontier models.
- LongBench-Cite: prompted GPT-4o 65.6 citation F1 with 220-token citations; LongCite-8B 72.0 with 85-token citations; SelfCite best variant 79.1. The GPT-4o judge agreed with humans 75.0% on recall and 88.8% on precision [snippet for the agreement figures]. [read for the F1 table] — [SelfCite, arXiv 2502.09604](https://arxiv.org/html/2502.09604), [LongCite, arXiv 2409.02897](https://arxiv.org/pdf/2409.02897)
- ALiiCE (NAACL 2025) scores at atomic-claim level and citation position. [snippet] — [ALiiCE, arXiv 2406.13375](https://arxiv.org/pdf/2406.13375)
- SourceCheckup (Wu et al., Nature Communications, April 2025): 800 medical questions, about 58,000 statement–source pairs, seven LLMs. Secondary write-ups report 50–90% of responses not fully supported by their cited sources and about 30% of GPT-4o-with-retrieval statements unsupported. The paper is paywalled to my fetch, so these figures are unverified against the full text. [snippet] — [Nature Communications](https://www.nature.com/articles/s41467-025-58551-6)

**Correctness versus faithfulness**
- Wallat et al. (ICTIR 2025) define correctness as "whether cited documents support the corresponding statements" and faithfulness as genuine reliance on the cited documents. They report "up to 57 percent of the citations" lack faithfulness (post-rationalisation). The abstract does not state the model or denominator; a search snippet names Command-R+. [read abstract] — [arXiv 2412.18004](https://arxiv.org/abs/2412.18004)
- A 2026 reproduction puts the unfaithful rate for an untrained baseline near one in seven on Wikipedia-based datasets. [snippet] — [arXiv 2609.23053](https://arxiv.org/html/2609.23053v1)
- A 2026 survey of agent provenance argues current systems blur citation presence, source relevance, claim support, contradiction and evidence omission. [snippet] — [arXiv 2606.04990](https://arxiv.org/pdf/2606.04990)

**Quote-first and extractive attribution**
- "Attribute First, then Generate" (ACL 2024) selects source spans first, then writes sentence by sentence, so the selected spans are the citations; it reports shorter citations with quality maintained. [snippet] — [arXiv 2403.17104](https://arxiv.org/html/2403.17104v2)
- "Verifiable by Design" / Quote-Tuning (NAACL 2025) raises the share of output quoted verbatim from pre-training data by 55–130% relative. It quotes from parametric memory, not supplied documents. [snippet] — [arXiv 2404.03862](https://web3.arxiv.org/pdf/2404.03862v1)
- "The Extractive-Abstractive Spectrum" ties better citation precision to choosing quotes before generating, and notes that finding the right quote inside a retrieved source remains hard. [snippet] — [arXiv 2411.17375](https://arxiv.org/html/2411.17375)
- Sub-sentence citation work exists (2024–2025). [snippet] — [arXiv 2406.06125](https://arxiv.org/pdf/2406.06125), [arXiv 2509.20859](https://arxiv.org/pdf/2509.20859)
- Survey: "Attribution, Citation, and Quotation" (Schreieder, Schopf, Färber; ACL 2026) analyses 134 papers and 300 evaluation metrics across seven dimensions, and names the lack of unified benchmarks as a field-wide problem. [read abstract] — [arXiv 2508.15396](https://arxiv.org/abs/2508.15396)

**Deterministic quote verification in practice**
- ResearchQA (July 2026): 6,211 QA pairs from 494 papers, eight models, scored with "a deterministic citation matcher"; citation metrics separated systems more clearly than LLM-judge scores. [read abstract] — [arXiv 2607.11074](https://arxiv.org/abs/2607.11074)
- An EU consultation pipeline "grounds every extraction in a verbatim quote from the source text" (20,951 quotes). A search snippet reports 99.1% passed exact-or-fuzzy matching. [read abstract; snippet for 99.1%] — [arXiv 2605.30995](https://arxiv.org/abs/2605.30995)

### Inferences
- The design is aligned with the quote-first/extractive line, which the literature treats as the most verifiable form of attribution.
- Published systems and benchmarks check entailment per claim using natural language inference or an LLM judge. TuskDB checks whether the quote appears in the pinned representation. Applications can assess entailment separately. The measured size of the remaining problem (tens of percent of statements or citations in several studies) means "checked citation" could be read as a stronger promise than it delivers.
- When writers choose paragraph-sized blocks, the links are coarser than the sentence, sub-sentence and atomic-claim granularity now common in evaluation. A paragraph with one valid quote can still contain several unsupported sentences.
- LLM judges for support are imperfect (75–89% agreement with humans in one benchmark), so adding a support check would produce a probabilistic signal, not a guarantee like the quote check.

### Gaps
- No single up-to-date table of citation precision/recall for late-2026 frontier models was found.
- FActScore and AIS/attributed-QA were not searched separately; I have no sourced figures for them here.
- SourceCheckup per-model numbers need checking against the paper itself.

## 4. Robust anchoring

### Takeaway
The design's selector set and exact/fuzzy/orphaned outcome mirror the W3C Web Annotation model and Hypothesis's long-standing practice, so it is standard practice, not new. Measured orphan rates on the live web are high (22–27% of annotations), and Hypothesis's fuzzy fallback has a documented false-positive mode. Pinning to a stored revision, as the design does, is what the W3C spec recommends to make position selectors safe.

### Cited Findings

**W3C Web Annotation Data Model**
- W3C Recommendation, 23 February 2017. Selector types: Fragment, CSS, XPath, Text Quote (exact + prefix + suffix), Text Position, Data Position, SVG, Range. [read] — [W3C annotation model](https://www.w3.org/TR/annotation-model/)
- Text Position is described as "very brittle" when the resource changes; the spec recommends pairing it with a State. `TimeState` records `sourceDate` and may link a `cached` copy. [read] — [W3C annotation model](https://www.w3.org/TR/annotation-model/)
- Multiple selectors on one resource should select the same content; if they differ the consumer must pick one. The spec text I read gives no re-anchoring procedure for changed documents (the last quarter of the page was not read). [read] — [W3C annotation model](https://www.w3.org/TR/annotation-model/)

**Hypothesis**
- Original design (22 April 2013): stores RangeSelector, TextPositionSelector and TextQuoteSelector with 32 characters of prefix and suffix. Re-attachment tries four strategies in order: range selector, position selector, context-first fuzzy match, then fuzzy match on the quote alone. It uses diff-match-patch (Bitap and Myers diff). The post gives no accuracy figures. [read] — [Hypothesis fuzzy anchoring](https://web.hypothes.is/blog/fuzzy-anchoring/)
- Current client, as described by third-party ports: fuzzy search runs only when exact lookup fails; error budget min(256, half the quote length); scoring weights 50 quote similarity, 20 prefix, 20 suffix, 2 position; no minimum acceptance score; PDF matching compares text with whitespace removed. [snippet, not verified against Hypothesis source] — [openmkview prior-art issue](https://github.com/dev-zapi/openmkview/issues/41), [maple PR](https://github.com/maple-kit/maple/pull/10)
- Unanchorable annotations are shown in an orphans tab (since client 1.2.0). [snippet] — [Showing orphaned annotations](https://web.hypothes.is/blog/showing-orphaned-annotations/)
- False positive: issue #7571 (opened 31 July 2026, closed 6 November 2026) reports the fuzzy fallback re-anchoring to a lookalike sentence in another paragraph after an edit, because the distinguishing word lay outside the 32-character context. A former maintainer framed it as a precision/recall trade-off. [read] — [hypothesis/client #7571](https://github.com/hypothesis/client/issues/7571)

**Measured orphan rates**
- Aturban, Nelson, Weigle: of 20,953 highlighted-text annotations, about 22% could no longer be attached to the live page; only about 12% of those could be re-attached from public web archives; 53% of still-attached annotations were at risk if the page changed. The authors conclude the target should be archived when the annotation is created. [read abstract] — [arXiv 1512.06195](https://arxiv.org/abs/1512.06195)
- The earlier conference version reports 27% orphaned, 61% at risk and about 3.5% recoverable, on 6,281 annotations. The two versions differ in sample. [snippet] — [TPDL 2015, Springer](https://link.springer.com/chapter/10.1007/978-3-319-24592-8_2)
- Pattanaik's 2022 thesis tests 1,110 annotations with 11,100 variants and claims a 9.5% robustness margin for its own algorithm over Hypothesis; an earlier paper claims 12.41%. The per-algorithm breakdown was truncated in my results. [snippet] — [Robust Web Annotations](https://www.researchgate.net/publication/362575887_Robust_Web_Annotations_in_Support_of_Knowledge_Co-Creation), [Dynamically Robust Annotations](https://www.researchgate.net/publication/339411800_Enabling_Social_Information_Exchange_via_Dynamically_Robust_Annotations)

**PDF bounding-box grounding in parsers**
- Docling: each item has `prov: list[ProvenanceItem]` with `page_no`, `bbox` and `charspan`. Open issues: `charspan` has no defined target string (`.text` versus `.orig`), and items without provenance are dropped by page-filtered export. [snippet of GitHub issues] — [docling-core #961](https://github.com/docling-project/docling-core/issues/961), [docling-core #1077](https://github.com/docling-project/docling-core/issues/1077)
- Azure Document Intelligence: `polygon` per element and `spans` (`offset`, length) into a concatenated reading-order `content` string. [snippet; schema page is about four years old] — [Microsoft connector reference](https://learn.microsoft.com/en-us/connectors/formrecognizer/)
- LlamaParse: `bbox` as x, y, w, h in page points with top-left origin; optional word/line/cell boxes; byte-offset `span` into the item's markdown. [snippet of official docs] — [LlamaParse bounding boxes](https://developers.llamaindex.ai/llamaparse/parse/features/layout-and-bounding-boxes/)
- Unstructured: `metadata.coordinates` with `points`, `system`, `layout_width`, `layout_height`; coordinates are not guaranteed for every document type. [snippet of official docs] — [Unstructured document elements](https://docs.unstructured.io/concepts/document-elements)
- Reducto: per-field `bbox` as page fractions plus confidence. [snippet] — [Reducto citations docs](https://docs.reducto.ai/configs/extract/citations)

### Inferences
- Page+bbox, text position and text quote with context is the same triple Hypothesis stores for PDFs and the W3C model defines. The design is using the established standard.
- Storing the revision removes the main cause of the 22–27% orphan rates, which were measured against unpinned live pages. Those rates are not a prediction for the design; they show what happens without pinning.
- The Hypothesis issue shows how a plausible fuzzy match can point to the wrong passage. TuskDB keeps the original citation pinned and saves up to five scored candidates. An application can require review or apply a threshold before requesting a citation to a new passage.
- Bbox coordinates are parser-specific (points, pixels, page fractions; different origins). A bbox selector is only stable relative to one parser version and one revision.

### Gaps
- No measured orphan or mis-anchor rates exist for PDF re-anchoring across document versions; all figures are for web pages.
- I found no published evaluation of diff-based anchor migration or text-fingerprint anchoring with numbers.
- Hypothesis's current matching constants were not verified against its source code.

## 5. Fine-grained provenance for derived data

### Takeaway
Statement-level provenance models are mature (Wikidata references, nanopublications, RDF 1.2 reifiers), but none of them propagates "source changed" to derived statements. That propagation appeared in 2026 research on LLM wikis and agent memory, at claim level with multi-hop dependency graphs. The design's span-level "source revised, these cited blocks affected" events are current with that work but shallower: one hop, textual only.

### Cited Findings

**Established models**
- Wikidata reifies each statement and attaches reference nodes; the most used reference properties are stated in (P248), retrieved (P813) and reference URL (P854). [snippet] — [Reference Statistics in Wikidata Topical Subsets](https://researchportal.hw.ac.uk/files/53252708/Reference_Statistics_in_Wikidata_Topical_Subsets_corrected_version.pdf)
- Nanopublications split into assertion, provenance and publication-info named graphs; a content hash in the identifier ("trusty URI") makes each one verifiable and immutable. [snippet] — [arXiv 2006.06341](https://arxiv.org/pdf/2006.06341), [arXiv 1411.2749](https://arxiv.org/pdf/1411.2749)
- RDF 1.2 adds triple terms and `rdf:reifies` for statements about statements (source, date, confidence). First Candidate Recommendation snapshots date to April 2026; several documents were still Working Drafts later in 2026. No result shows full Recommendation status. [snippet] — [RDF 1.2 Turtle WD](https://www.w3.org/TR/2026/WD-rdf12-turtle-20260723/), [RDF 1.2 status slides](https://www.lassila.org/publications/2026/lassila+gschwend-kgc2026.pdf)

**2026 work on change propagation**
- Zhang, "Provenance-Native Audit Infrastructure for LLM-Maintained Wiki Knowledge Systems" (Artificial Intelligence and Emerging Technologies, 2026, DOI 10.53941/aiet.2026.100010): a typed claim-level provenance graph stored in SQLite, a combined textual and semantic diff to catch silent LLM edits, and multi-hop invalidation along evidence–claim–rule–decision chains. Reported: every downstream dependent caught, no spurious propagation, under 600 ms per retraction event; three baselines did not reach dependents. I could not read the PDF, so the evaluation scale is unknown. [snippet] — [Landing page](https://www.sciltp.com/journals/aiet/articles/2608004851)
- PACMI (5 October 2026): a provenance graph over agent memories with typed dependency edges and a four-state validity lattice; validity changes cascade to dependents; nothing is deleted. Benchmark of 100 cases and 300 queries. Removing cascading propagation raised final-answer errors from 3 to 11, but that difference was not significant at 0.05. [read abstract] — [arXiv 2610.05732](https://arxiv.org/abs/2610.05732)
- "LLM Memory After Source Revocation": withdrawing a source does not stop its claims resurfacing through cached answers and model-written notes. [snippet] — [arXiv 2612.12564](https://bytez.com/docs/arxiv/2612.12564/paper)
- "Change-Provenant Supervision": missing edges cannot be detected from inside a recorded dependency graph, so graph-scoped invalidation alone does not justify trust; independent revalidation is the proposed remedy. [snippet] — [arXiv 2609.28574](https://arxiv.org/html/2609.28574)
- A practitioner post recommends passage-level pinning, so staleness fires only when the backing span is edited, and treats the pipeline (prompt, chunker, extraction schema) as a dependency too. [snippet] — [Medium post](https://tam159.medium.com/what-a-knowledge-base-actually-looks-like-a091f569261a)
- Related: claim-level provenance for multi-agent knowledge systems, citing Karpathy's 2026 "LLM Wiki" sketch as the pattern's origin. [snippet] — [arXiv 2607.24117](https://arxiv.org/pdf/2607.24117)

### Inferences
- "Source revision changed, here are the affected blocks" at span level is not offered by any vendor API or mainstream framework I found. It does exist in 2026 academic prototypes, so the design is current with research, not ahead of it.
- The 2026 prototypes go further in two directions the design does not: multi-hop propagation (claims derived from other claims) and semantic diff. If pages in the design cite other pages or summarise summaries, one-hop anchor events will miss transitive staleness.
- Changing an extractor can move a passage without changing the source bytes. TuskDB identifies a representation by the input blob, producer, producer version and configuration hash. A citation pins the representation used to check its quote.
- The missing-edge finding applies directly: a block that relies on a source but carries no citation is invisible to change propagation.

### Gaps
- I searched W3C PROV and classic data-lineage systems only indirectly; no span-level lineage system outside the LLM context was found.
- The Zhang paper's corpus size, baselines and prior-art list could not be read.

## 6. Pinning citations to immutable revisions and detecting changed cited text

### Takeaway
Pinning a citation to an immutable copy is long-established (Wikipedia `oldid`, Perma.cc, Wayback/Memento, Robust Links, trusty URIs), and the measured need for it is strong: most cited web pages change. What existing systems lack is automatic detection that the specific cited passage changed. The design's re-anchoring job does that, which is uncommon outside annotation tools.

### Cited Findings
- Wikipedia permanent links pin a revision by `oldid` (equivalent to `Special:Permalink/<id>`); fidelity covers the main text, not the whole rendered page. [snippet] — [Help:Permanent link](https://en.wikipedia.org/wiki/Help:Permanent_link)
- Robust Links decorate a link with `data-originalurl`, `data-versionurl` and `data-versiondate`, and are described as addressing both link rot and content drift. [snippet] — [Robust Links spec](https://mementoweb.org/robustlinks/spec/), [Code4Lib article](https://journal.code4lib.org/articles/15509)
- InternetArchiveBot repairs dead Wikipedia links after the fact with the capture nearest the posting date; a 2022 study recommends "Links must be sanity-checked and archived when posted." [snippet] — [IMC '22 paper](https://web.eecs.umich.edu/~harshavm/papers/imc22.pdf)
- "Scholarly Context Adrift" (Jones et al., PLOS ONE 2016): for about three in four URI references the live content no longer matched the version cited (76.35% of 241,091 comparable references, per the search summary). [snippet] — [OSTI copy](https://www.osti.gov/pages/servlets/purl/1627808)
- Harvard study of New York Times links: 13% of 4,500 still-working links had drifted significantly. [snippet] — [Harvard DASH](https://dash.harvard.edu/server/api/core/bitstreams/10737af1-7d3d-459b-8ef8-177a6b27add8/content)
- Zittrain, Albert and Lessig (2014): more than 70% of URLs in three Harvard law journals and 50% in US Supreme Court opinions no longer led to the cited material; Perma.cc was the response. Figures are from secondary pages. [snippet] — [Perma paper](https://www.researchgate.net/publication/271664850_Perma_Scoping_and_Addressing_the_Problem_of_Link_and_Reference_Rot_in_Legal_Citations)
- The W3C annotation model's `TimeState` with a `cached` copy is the standard's hook for version pinning. [read] — [W3C annotation model](https://www.w3.org/TR/annotation-model/)
- Nanopublication trusty URIs are content-addressed identifiers. [snippet] — [arXiv 2006.06341](https://arxiv.org/pdf/2006.06341)

### Inferences
- Storing the cited revision is the practice these studies recommend ("archive at creation"). The design follows best practice here.
- The archival systems above keep the old version reachable but do not tell the citing author that the passage changed. Passage-level change detection on a new revision is the design's most distinctive element relative to deployed systems, though the mechanism is borrowed from annotation re-anchoring.

### Gaps
- No search result covered URL text fragments (`#:~:text=`) or Wikipedia's `archive-url` citation parameters.
- I found no deployed citation system that automatically flags "the cited passage differs in the new version" for LLM-written text.

## 7. Reliability of exact-quote matching against PDF-extracted text

### Takeaway
With normalisation, verbatim-quote verification passes roughly 95–99% of model quotes in the small studies available, and a large share of the failures are extraction artefacts, not fabrication. TuskDB versions its matching rules. Extraction errors remain a source of false rejections.

### Cited Findings
- Data-extraction study: of 78 quotes, 69 matched exactly, 6 only at a fuzzy stage and 3 were not located; matching succeeded for 97.4% with text input against 94.9% with PDF input. Normalisation covered whitespace, end-of-line hyphenation, ligatures and full-/half-width forms. [snippet] — [arXiv 2612.27714](https://bytez.com/docs/arxiv/2612.27714/paper)
- E2ER project: four of six rejected quotes were PDF artefacts (line-break hyphens appearing as hyphen+space, an "fi" ligature); the apparent fabrication rate fell from 1.1% to about 0.4% after adding ligature folding and a whitespace-and-hyphen-stripped fallback. [snippet] — [E2ER PR #100](https://github.com/bhanneke/E2ER-project/pull/100)
- EU consultation pipeline: about 0.9% of quotes failed both exact and fuzzy matching. [snippet] — [arXiv 2605.30995](https://arxiv.org/html/2605.30995)
- ResearchQA attributes failed exact matches on PyPDF2 output to hyphenation, mid-word spaces, ligatures and smart quotes, and rejected embedding similarity because near-topic fabrications could pass. [snippet] — [arXiv 2607.11074](https://arxiv.org/pdf/2607.11074)
- Further causes named in a tooling issue: two-column interleaving under `pdftotext -layout`, and OCR character substitutions. Proposed result labels: EXACT, NORMALISED, FUZZY, NOT FOUND. [snippet] — [agent-ready-papers #48](https://github.com/ducroq/agent-ready-papers/issues/48)
- lodge-verbatim (Apache-2.0, 2 commits, 0 stars) normalises with Unicode NFKC (ligatures, full-width forms, ellipsis, unusual spaces), straightens typographic quotes, unifies dash variants, removes soft hyphens, resolves line-break hyphens per instance, and collapses whitespace. It keeps a map from each normalised character back to the original offset. It deliberately does not fold superscripts, subscripts or fractions. Documented misses from its word-boundary rule: `$4.2` is not found in `$4.25`; `4.2%` is not found in `-4.2%`. [read] — [lodge-verbatim](https://github.com/lodge-data/lodge-verbatim)
- Hypothesis's PDF path compares text with whitespace removed. [snippet] — [openmkview prior-art issue](https://github.com/dev-zapi/openmkview/issues/41)
- Fuzzy fallbacks in open tools use thresholds such as 90% RapidFuzz partial ratio or 95% token overlap. [snippet] — [ArticlesAgent](https://github.com/dbotache/ArticlesAgent), [Verbatim-AI](https://github.com/suborno251/Verbatim-AI)
- The Anthropic API avoids the problem by never asking the model to reproduce text: it returns `cited_text` extracted on the API side. [read] — [Citations docs](https://platform.claude.com/docs/en/build-with-claude/citations)

### Inferences
- The [matcher](../../03%20TuskDB%20components%20and%20modules.md) uses Unicode NFKC, collapses whitespace, joins words split by line-end hyphens, removes soft hyphens and folds typographic quotes and dashes. An application may need to supply a better extraction to correct mid-word spaces, interleaved columns or OCR substitutions.
- Line-end hyphenation is ambiguous (a real hyphen versus a break hyphen); the careful implementations decide per instance or try both.
- A normalised match needs an offset map back to the stored text, or the text-position selector will point at the wrong characters.
- Because the model must reproduce the quote for a post-hoc check, an alternative with no false rejections is to have the agent select by offsets or unit IDs and let the system copy the text, which is how the Anthropic API works.
- A short quote can match several passages. TuskDB returns `ambiguous_quote` and requires the writer to choose a proposal with selectors. Even a unique match leaves the application to determine whether the passage supports the claim.

### Gaps
- All numbers come from small studies or project logs; there is no large-scale benchmark of quote-match reliability on PDF text across parsers and models.
- No data was found on match reliability for tables, equations or scanned/OCR documents specifically.
