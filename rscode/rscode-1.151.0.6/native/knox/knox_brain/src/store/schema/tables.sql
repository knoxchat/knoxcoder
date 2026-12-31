-- Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
-- The tables of brain.sqlite as a new database starts; `schema.rs` adds the later columns. SQLite keeps this text in the
-- file, so the indentation inside a statement is that of 2.x: both versions then have the same schema, byte for byte.

CREATE TABLE IF NOT EXISTS brain_sessions (
      id TEXT PRIMARY KEY,
      title TEXT NOT NULL DEFAULT 'Untitled Session',
      workspace_directory TEXT NOT NULL DEFAULT '',
      project_id TEXT NOT NULL DEFAULT '',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      message_count INTEGER NOT NULL DEFAULT 0,
      summary TEXT DEFAULT NULL,
      summary_node_id INTEGER,
      is_active INTEGER NOT NULL DEFAULT 1
    );

CREATE TABLE IF NOT EXISTS brain_episodic (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      session_id TEXT NOT NULL,
      type TEXT NOT NULL DEFAULT 'user_message',
      role TEXT NOT NULL DEFAULT 'user',
      content TEXT NOT NULL,
      token_count INTEGER NOT NULL DEFAULT 0,
      importance_score REAL NOT NULL DEFAULT 0.5,
      emotional_valence TEXT NOT NULL DEFAULT 'neutral',
      salience REAL NOT NULL DEFAULT 0.5,
      tier TEXT NOT NULL DEFAULT 'hot',
      metadata TEXT NOT NULL DEFAULT '{}',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      stability REAL,
      difficulty REAL NOT NULL DEFAULT 5,
      i0 REAL,
      helpful_count INTEGER NOT NULL DEFAULT 0,
      unhelpful_count INTEGER NOT NULL DEFAULT 0,
      valid_from DATETIME,
      valid_to DATETIME,
      parent_id INTEGER,
      summary_of TEXT,
      tombstoned_at DATETIME,
      tombstone_reason TEXT,
      FOREIGN KEY (session_id) REFERENCES brain_sessions(id) ON DELETE CASCADE
    );

CREATE TABLE IF NOT EXISTS brain_semantic (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      category TEXT NOT NULL DEFAULT 'fact',
      title TEXT NOT NULL,
      content TEXT NOT NULL,
      source_session_id TEXT DEFAULT NULL,
      keywords TEXT NOT NULL DEFAULT '',
      importance_score REAL NOT NULL DEFAULT 0.5,
      emotional_valence TEXT NOT NULL DEFAULT 'neutral',
      salience REAL NOT NULL DEFAULT 0.5,
      retrieval_count INTEGER NOT NULL DEFAULT 0,
      inject_count INTEGER NOT NULL DEFAULT 0,
      tier TEXT NOT NULL DEFAULT 'hot',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      last_accessed_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      expires_at DATETIME DEFAULT NULL,
      topic_id INTEGER DEFAULT NULL,
      task_id TEXT DEFAULT NULL,
      mismatch_count INTEGER NOT NULL DEFAULT 0,
      mismatch_until DATETIME DEFAULT NULL,
      mismatch_topic_id INTEGER DEFAULT NULL,
      stability REAL,
      difficulty REAL NOT NULL DEFAULT 5,
      i0 REAL,
      helpful_count INTEGER NOT NULL DEFAULT 0,
      unhelpful_count INTEGER NOT NULL DEFAULT 0,
      valid_from DATETIME,
      valid_to DATETIME,
      parent_id INTEGER,
      summary_of TEXT,
      tombstoned_at DATETIME,
      tombstone_reason TEXT,
      FOREIGN KEY (source_session_id) REFERENCES brain_sessions(id) ON DELETE SET NULL
    );

CREATE TABLE IF NOT EXISTS brain_associations (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      source_type TEXT NOT NULL,
      source_id INTEGER NOT NULL,
      target_type TEXT NOT NULL,
      target_id INTEGER NOT NULL,
      relationship TEXT NOT NULL DEFAULT 'related',
      strength REAL NOT NULL DEFAULT 0.5,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_entities (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      name TEXT NOT NULL,
      entity_type TEXT NOT NULL DEFAULT 'custom',
      description TEXT NOT NULL DEFAULT '',
      properties TEXT NOT NULL DEFAULT '{}',
      confidence REAL NOT NULL DEFAULT 0.8,
      mention_count INTEGER NOT NULL DEFAULT 1,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      valid_from DATETIME,
      valid_to DATETIME,
      canonical_id INTEGER
    );

CREATE TABLE IF NOT EXISTS brain_graph_edges (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      source_entity_id INTEGER NOT NULL,
      target_entity_id INTEGER NOT NULL,
      relationship TEXT NOT NULL DEFAULT 'related',
      weight REAL NOT NULL DEFAULT 0.5,
      properties TEXT NOT NULL DEFAULT '{}',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      valid_from DATETIME,
      valid_to DATETIME,
      canonical_id INTEGER,
      FOREIGN KEY (source_entity_id) REFERENCES brain_entities(id) ON DELETE CASCADE,
      FOREIGN KEY (target_entity_id) REFERENCES brain_entities(id) ON DELETE CASCADE
    );

CREATE TABLE IF NOT EXISTS brain_learning_patterns (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      goal_type TEXT NOT NULL DEFAULT 'other',
      pattern_signature TEXT NOT NULL,
      description TEXT NOT NULL DEFAULT '',
      success_count INTEGER NOT NULL DEFAULT 0,
      failure_count INTEGER NOT NULL DEFAULT 0,
      confidence REAL NOT NULL DEFAULT 0.5,
      avg_tokens_used REAL NOT NULL DEFAULT 0,
      last_used_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      metadata TEXT NOT NULL DEFAULT '{}'
    );

CREATE TABLE IF NOT EXISTS brain_procedures (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      name TEXT NOT NULL,
      description TEXT NOT NULL DEFAULT '',
      steps TEXT NOT NULL DEFAULT '[]',
      trigger_pattern TEXT NOT NULL DEFAULT '',
      success_rate REAL NOT NULL DEFAULT 0.0,
      execution_count INTEGER NOT NULL DEFAULT 0,
      last_executed_at DATETIME DEFAULT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      category TEXT NOT NULL DEFAULT 'general'
    );

CREATE TABLE IF NOT EXISTS brain_tags (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      memory_type TEXT NOT NULL,
      memory_id INTEGER NOT NULL,
      tag TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      UNIQUE(memory_type, memory_id, tag)
    );

CREATE TABLE IF NOT EXISTS brain_collections (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      name TEXT NOT NULL UNIQUE,
      description TEXT NOT NULL DEFAULT '',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_collection_items (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      collection_id INTEGER NOT NULL,
      memory_type TEXT NOT NULL,
      memory_id INTEGER NOT NULL,
      added_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      FOREIGN KEY (collection_id) REFERENCES brain_collections(id) ON DELETE CASCADE,
      UNIQUE(collection_id, memory_type, memory_id)
    );

CREATE TABLE IF NOT EXISTS brain_config (
      key TEXT PRIMARY KEY,
      value TEXT NOT NULL,
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_checkpoints (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      label TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      semantic_count INTEGER NOT NULL DEFAULT 0,
      entity_count INTEGER NOT NULL DEFAULT 0,
      pattern_count INTEGER NOT NULL DEFAULT 0,
      snapshot_path TEXT NOT NULL DEFAULT '',
      workspace_checkpoint_id TEXT
    );

CREATE TABLE IF NOT EXISTS brain_rate_limits (
      id INTEGER PRIMARY KEY CHECK (id = 1),
      calls_this_hour INTEGER NOT NULL DEFAULT 0,
      tokens_this_hour INTEGER NOT NULL DEFAULT 0,
      hour_start INTEGER NOT NULL DEFAULT 0,
      denied_count INTEGER NOT NULL DEFAULT 0
    );

CREATE TABLE IF NOT EXISTS brain_audit_log (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      action TEXT NOT NULL,
      target_type TEXT NOT NULL,
      target_id TEXT DEFAULT NULL,
      details TEXT NOT NULL DEFAULT '{}',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_session_topics (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      session_id TEXT NOT NULL,
      topic TEXT NOT NULL,
      keywords TEXT NOT NULL DEFAULT '',
      message_range_start INTEGER NOT NULL DEFAULT 0,
      message_range_end INTEGER NOT NULL DEFAULT 0,
      confidence REAL NOT NULL DEFAULT 0.5,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      FOREIGN KEY (session_id) REFERENCES brain_sessions(id) ON DELETE CASCADE
    );

CREATE TABLE IF NOT EXISTS brain_tasks (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL,
      topic_id INTEGER DEFAULT NULL,
      title TEXT NOT NULL,
      opened_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      closed_at DATETIME DEFAULT NULL,
      FOREIGN KEY (session_id) REFERENCES brain_sessions(id) ON DELETE CASCADE
    );

CREATE TABLE IF NOT EXISTS brain_recipes (
      id TEXT PRIMARY KEY,
      project_id TEXT NOT NULL DEFAULT '',
      scope TEXT NOT NULL DEFAULT 'project' CHECK (scope IN ('project', 'global')),
      status TEXT NOT NULL DEFAULT 'candidate'
        CHECK (status IN ('candidate', 'verified', 'quarantined', 'retired')),
      title TEXT NOT NULL DEFAULT '',
      intent_text TEXT NOT NULL DEFAULT '',
      intent_fingerprint TEXT NOT NULL DEFAULT '',
      family_id TEXT NOT NULL DEFAULT '',
      slots TEXT NOT NULL DEFAULT '[]',
      slot_values TEXT NOT NULL DEFAULT '{}',
      preconditions TEXT NOT NULL DEFAULT '[]',
      oracle_kind TEXT NOT NULL DEFAULT ''
        CHECK (oracle_kind IN ('', 'build', 'test', 'lsp', 'user')),
      oracle_command TEXT NOT NULL DEFAULT '',
      oracle_passed_at DATETIME DEFAULT NULL,
      replay_count INTEGER NOT NULL DEFAULT 0,
      ok_count INTEGER NOT NULL DEFAULT 0,
      reverted_count INTEGER NOT NULL DEFAULT 0,
      failed_verify_count INTEGER NOT NULL DEFAULT 0,
      capture_count INTEGER NOT NULL DEFAULT 1,
      user_accepted_at DATETIME DEFAULT NULL,
      source_session_id TEXT DEFAULT NULL,
      memory_id INTEGER DEFAULT NULL,
      pinned INTEGER NOT NULL DEFAULT 0,
      notes TEXT NOT NULL DEFAULT '',
      helpful_count INTEGER NOT NULL DEFAULT 0,
      unhelpful_count INTEGER NOT NULL DEFAULT 0,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      last_replayed_at DATETIME DEFAULT NULL
    );

CREATE TABLE IF NOT EXISTS brain_recipe_steps (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      recipe_id TEXT NOT NULL,
      seq INTEGER NOT NULL,
      kind TEXT NOT NULL CHECK (kind IN ('write_file', 'delete_file', 'command')),
      path TEXT NOT NULL DEFAULT '',
      blob_hash TEXT NOT NULL DEFAULT '',
      base_blob_hash TEXT NOT NULL DEFAULT '',
      checkpoint_id TEXT NOT NULL DEFAULT '',
      command TEXT NOT NULL DEFAULT '',
      FOREIGN KEY (recipe_id) REFERENCES brain_recipes(id) ON DELETE CASCADE,
      UNIQUE (recipe_id, seq)
    );

CREATE TABLE IF NOT EXISTS brain_memory_outcomes (
      memory_id INTEGER PRIMARY KEY,
      verified_count INTEGER NOT NULL DEFAULT 0,
      revert_count INTEGER NOT NULL DEFAULT 0,
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_memory_supersessions (
      old_id INTEGER PRIMARY KEY,
      new_id INTEGER NOT NULL,
      reason TEXT NOT NULL DEFAULT '',
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_summary_tree (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      parent_id INTEGER,
      kind TEXT NOT NULL DEFAULT 'node',
      leaf_type TEXT,
      leaf_id TEXT,
      text TEXT NOT NULL DEFAULT '',
      token_count INTEGER NOT NULL DEFAULT 0,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_attribution (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      turn_id TEXT,
      session_id TEXT,
      mem_type TEXT NOT NULL DEFAULT '',
      mem_id TEXT NOT NULL DEFAULT '',
      injected INTEGER NOT NULL DEFAULT 0,
      cited INTEGER NOT NULL DEFAULT 0,
      helpful INTEGER,
      channel TEXT,
      score REAL,
      source TEXT NOT NULL DEFAULT 'turn',
      propensity REAL,
      scope_key TEXT,
      features TEXT,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_calibration (
      scope_key TEXT PRIMARY KEY,
      n INTEGER NOT NULL DEFAULT 0,
      points TEXT NOT NULL DEFAULT '[]',
      updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_memory_anchors (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      memory_id INTEGER NOT NULL,
      kind TEXT NOT NULL,
      ref TEXT NOT NULL,
      version TEXT NOT NULL,
      stale_at DATETIME,
      checked_at DATETIME,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      UNIQUE (memory_id, kind, ref)
    );

CREATE TABLE IF NOT EXISTS brain_project_aliases (
      alias TEXT PRIMARY KEY,
      project_id TEXT NOT NULL,
      kind TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_turn_voids (
      turn_id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL,
      reason TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    );

CREATE TABLE IF NOT EXISTS brain_conflict_reviews (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      older_id INTEGER NOT NULL,
      newer_id INTEGER NOT NULL,
      verdict TEXT NOT NULL,
      confidence REAL NOT NULL DEFAULT 0,
      status TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      resolved_at DATETIME,
      UNIQUE (older_id, newer_id)
    );

CREATE TABLE IF NOT EXISTS brain_edge_evidence (
      edge_id INTEGER NOT NULL,
      mem_type TEXT NOT NULL,
      mem_id INTEGER NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      PRIMARY KEY (edge_id, mem_type, mem_id)
    );

CREATE TABLE IF NOT EXISTS brain_memory_sources (
      memory_id INTEGER NOT NULL,
      derivation INTEGER NOT NULL,
      source_type TEXT NOT NULL,
      source_id INTEGER NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      PRIMARY KEY (memory_id, derivation, source_type, source_id)
    );

CREATE TABLE IF NOT EXISTS brain_term_links (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      q_term TEXT NOT NULL,
      m_term TEXT NOT NULL,
      mem_type TEXT NOT NULL,
      mem_id INTEGER NOT NULL,
      question_id INTEGER,
      attribution_id INTEGER NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      UNIQUE (attribution_id, q_term, m_term)
    );

CREATE TABLE IF NOT EXISTS brain_recipe_lex (
      id INTEGER PRIMARY KEY,
      recipe_id TEXT NOT NULL UNIQUE,
      title TEXT NOT NULL DEFAULT '',
      intent_text TEXT NOT NULL DEFAULT '',
      intent_fingerprint TEXT NOT NULL DEFAULT '',
      paths TEXT NOT NULL DEFAULT ''
    );
