use async_trait::async_trait;
use parking_lot::Mutex;
use sousou_algo::{normalize_cjk, GLOBAL_JIEBA};
use sousou_core::*;
use std::path::Path;
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, Value, FAST, STORED, STRING,
};
use tantivy::tokenizer::{Token, TokenStream, Tokenizer};
use tantivy::{doc, Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term};

const TOKENIZER_NAME: &str = "sousou_jieba";

/// Custom Tantivy Tokenizer combining Traditional->Simplified normalization,
/// Jieba search-mode segmentation, and alphanumeric code preservation.
#[derive(Clone)]
pub struct SousouJiebaTokenizer;

pub struct VecTokenStream {
    tokens: Vec<Token>,
    index: usize,
}

impl TokenStream for VecTokenStream {
    fn advance(&mut self) -> bool {
        if self.index < self.tokens.len() {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn token(&self) -> &Token {
        &self.tokens[self.index - 1]
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.index - 1]
    }
}

impl Tokenizer for SousouJiebaTokenizer {
    type TokenStream<'a> = VecTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> {
        let normalized = normalize_cjk(text);
        let words = GLOBAL_JIEBA.cut_for_search(&normalized, true);
        let mut tokens = Vec::with_capacity(words.len());
        let mut pos = 0usize;

        for w in words {
            let trimmed = w.word.trim();
            if trimmed.is_empty()
                || trimmed
                    .chars()
                    .all(|c| c.is_whitespace() || c.is_ascii_punctuation())
            {
                continue;
            }
            tokens.push(Token {
                offset_from: 0,
                offset_to: trimmed.len(),
                position: pos,
                text: trimmed.to_string(),
                position_length: 1,
            });
            pos += 1;
        }

        VecTokenStream { tokens, index: 0 }
    }
}

/// Twitter `Earlybird` equivalent: real-time inverted index powered by Tantivy + custom Chinese/Code tokenizer.
pub struct TantivyLexicalIndex {
    index: Index,
    reader: IndexReader,
    writer: Mutex<IndexWriter>,
    f_doc_id: Field,
    f_doc_kind: Field,
    f_title: Field,
    f_peer_title: Field,
    f_body: Field,
    f_media_codes: Field,
    f_payload_json: Field,
}

impl TantivyLexicalIndex {
    pub fn open_or_in_ram(dir_path: Option<&str>) -> Result<Self> {
        let mut schema_builder = Schema::builder();

        let text_indexing = TextFieldIndexing::default()
            .set_tokenizer(TOKENIZER_NAME)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions);
        let text_opts = TextOptions::default().set_indexing_options(text_indexing);

        let f_doc_id = schema_builder.add_text_field("doc_id", STRING | STORED);
        let f_doc_kind = schema_builder.add_text_field("doc_kind", STRING | FAST);
        let f_title = schema_builder.add_text_field("title", text_opts.clone());
        let f_peer_title = schema_builder.add_text_field("peer_title", text_opts.clone());
        let f_body = schema_builder.add_text_field("body", text_opts);
        let f_media_codes = schema_builder.add_text_field("media_codes", STRING);
        let f_payload_json = schema_builder.add_text_field("payload_json", STORED);

        let schema = schema_builder.build();

        let index = if let Some(path_str) = dir_path {
            let p = Path::new(path_str);
            std::fs::create_dir_all(p)
                .map_err(|e| SousouError::Index(format!("mkdir tantivy dir failed: {e}")))?;
            let mmap_dir = tantivy::directory::MmapDirectory::open(p)
                .map_err(|e| SousouError::Index(format!("open tantivy mmap dir failed: {e}")))?;
            Index::open_or_create(mmap_dir, schema)
                .map_err(|e| SousouError::Index(format!("open tantivy index failed: {e}")))?
        } else {
            Index::create_in_ram(schema)
        };

        index
            .tokenizers()
            .register(TOKENIZER_NAME, SousouJiebaTokenizer);

        let writer = index
            .writer(50_000_000)
            .map_err(|e| SousouError::Index(format!("create tantivy writer failed: {e}")))?;

        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(|e| SousouError::Index(format!("create tantivy reader failed: {e}")))?;

        Ok(Self {
            index,
            reader,
            writer: Mutex::new(writer),
            f_doc_id,
            f_doc_kind,
            f_title,
            f_peer_title,
            f_body,
            f_media_codes,
            f_payload_json,
        })
    }

    pub fn upsert_document(&self, doc: &IndexedDocument) -> Result<()> {
        let payload = serde_json::to_string(doc)
            .map_err(|e| SousouError::Index(format!("serialize doc failed: {e}")))?;

        let mut writer = self.writer.lock();
        writer.delete_term(Term::from_field_text(self.f_doc_id, &doc.doc_id));

        let mut tdoc = doc!(
            self.f_doc_id => doc.doc_id.as_str(),
            self.f_doc_kind => doc.doc_kind.as_str(),
            self.f_title => doc.title.as_str(),
            self.f_peer_title => doc.peer_title.as_str(),
            self.f_body => doc.body.as_str(),
            self.f_payload_json => payload,
        );
        for code in &doc.media_codes {
            tdoc.add_text(self.f_media_codes, code.to_ascii_uppercase());
        }

        writer
            .add_document(tdoc)
            .map_err(|e| SousouError::Index(format!("tantivy add_document failed: {e}")))?;
        writer
            .commit()
            .map_err(|e| SousouError::Index(format!("tantivy commit failed: {e}")))?;
        drop(writer);

        let _ = self.reader.reload();
        Ok(())
    }

    /// Removes documents from the inverted index (takedown / moderation).
    pub fn remove_documents(&self, doc_ids: &[String]) -> Result<()> {
        if doc_ids.is_empty() {
            return Ok(());
        }
        let mut writer = self.writer.lock();
        for id in doc_ids {
            writer.delete_term(Term::from_field_text(self.f_doc_id, id));
        }
        writer
            .commit()
            .map_err(|e| SousouError::Index(format!("tantivy commit failed: {e}")))?;
        drop(writer);
        let _ = self.reader.reload();
        Ok(())
    }
}

#[async_trait]
impl CandidateSource for TantivyLexicalIndex {
    fn source_name(&self) -> &'static str {
        "tantivy_earlybird_lexical"
    }

    async fn retrieve(
        &self,
        query: &HydratedQuery,
        request: &SearchRequest,
        limit: usize,
    ) -> Result<Vec<RecalledCandidate>> {
        let searcher = self.reader.searcher();

        let mut parser =
            QueryParser::for_index(&self.index, vec![self.f_title, self.f_peer_title, self.f_body]);
        parser.set_field_boost(self.f_title, 3.0);
        parser.set_field_boost(self.f_peer_title, 1.8);
        parser.set_field_boost(self.f_body, 1.0);

        let mut full_q_str = query.normalized_text.clone();
        for syn in &query.expanded_terms {
            full_q_str.push(' ');
            full_q_str.push_str(syn);
        }

        let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        if !full_q_str.trim().is_empty() {
            if let Ok(parsed_q) = parser.parse_query(&full_q_str) {
                clauses.push((Occur::Should, parsed_q));
            }
        }

        // High-boost exact media code term clauses (e.g. SSNI-888 / FC2-PPV-3192841)
        for code in &query.extracted_codes {
            let term = Term::from_field_text(self.f_media_codes, &code.to_ascii_uppercase());
            let tq = TermQuery::new(term, IndexRecordOption::Basic);
            clauses.push((
                Occur::Should,
                Box::new(tantivy::query::BoostQuery::new(Box::new(tq), 6.0)),
            ));
        }

        if clauses.is_empty() {
            return Ok(Vec::new());
        }

        let text_bool = BooleanQuery::new(clauses);
        let root_query: Box<dyn Query> = if let Some(cat) = request.category_filter {
            let cat_term = Term::from_field_text(self.f_doc_kind, cat.as_str());
            let cat_q = TermQuery::new(cat_term, IndexRecordOption::Basic);
            Box::new(BooleanQuery::new(vec![
                (Occur::Must, Box::new(text_bool)),
                (Occur::Must, Box::new(cat_q)),
            ]))
        } else {
            Box::new(text_bool)
        };

        let top_docs = searcher
            .search(&root_query, &TopDocs::with_limit(limit).order_by_score())
            .map_err(|e| SousouError::Index(format!("tantivy search failed: {e}")))?;

        let mut out = Vec::with_capacity(top_docs.len());
        for (rank_idx, (score, doc_addr)) in top_docs.into_iter().enumerate() {
            if let Ok(retrieved) = searcher.doc::<TantivyDocument>(doc_addr) {
                if let Some(json_str) = retrieved
                    .get_first(self.f_payload_json)
                    .and_then(|v| v.as_str())
                {
                    if let Ok(doc) = serde_json::from_str::<IndexedDocument>(json_str) {
                        out.push(RecalledCandidate {
                            document: doc,
                            lexical_rank: Some(rank_idx + 1),
                            lexical_score: score as f64,
                            vector_rank: None,
                            vector_score: 0.0,
                        });
                    }
                }
            }
        }
        Ok(out)
    }
}
