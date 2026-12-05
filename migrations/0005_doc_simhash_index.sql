-- 0005: the same promotion pasted into many channels shares one fingerprint; find those fast.
CREATE INDEX IF NOT EXISTS idx_docs_simhash ON indexed_documents (simhash) WHERE simhash <> 0;
