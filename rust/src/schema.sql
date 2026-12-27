CREATE TABLE IF NOT EXISTS config (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL,
    current_user TEXT NOT NULL DEFAULT '',
    current_bucket TEXT NOT NULL DEFAULT '',
    current_project TEXT NOT NULL DEFAULT '',
    max_upload_size INTEGER NOT NULL,
    max_large_upload_size INTEGER NOT NULL,
    upload_chunk_size INTEGER NOT NULL,
    upload_session_ttl_seconds INTEGER NOT NULL,
    upload_max_active_per_user INTEGER NOT NULL,
    size_unit TEXT NOT NULL,
    language TEXT NOT NULL,
    token_ttl_seconds INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS server_config (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL,
    enabled INTEGER NOT NULL,
    host TEXT NOT NULL,
    port INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS user_account (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL,
    user_id TEXT,
    username TEXT,
    password_hash TEXT,
    password_salt TEXT,
    token TEXT,
    token_issued_at TEXT,
    token_expires_at TEXT,
    current_bucket TEXT,
    current_project TEXT,
    created_at TEXT,
    updated_at TEXT,
    last_login_at TEXT,
    password_changed INTEGER NOT NULL DEFAULT 0,
    avatar TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS files (
    file_id TEXT PRIMARY KEY,
    seq INTEGER NOT NULL,
    user TEXT,
    bucket TEXT,
    project TEXT,
    file_name TEXT,
    extension TEXT,
    file_type TEXT,
    size INTEGER NOT NULL,
    md5 TEXT,
    is_trash INTEGER NOT NULL DEFAULT 0,
    trash_reason TEXT,
    deleted_at TEXT
);

CREATE TABLE IF NOT EXISTS big_files (
    file_id TEXT PRIMARY KEY,
    seq INTEGER NOT NULL,
    user TEXT,
    bucket TEXT,
    project TEXT,
    file_name TEXT,
    extension TEXT,
    file_type TEXT,
    size INTEGER NOT NULL,
    md5 TEXT,
    is_trash INTEGER NOT NULL DEFAULT 0,
    trash_reason TEXT,
    deleted_at TEXT
);

CREATE TABLE IF NOT EXISTS share_records (
    share_id TEXT PRIMARY KEY,
    seq INTEGER NOT NULL,
    token TEXT NOT NULL UNIQUE,
    file_id TEXT,
    file_name TEXT,
    bucket TEXT,
    project TEXT,
    size INTEGER NOT NULL,
    md5 TEXT,
    extension TEXT,
    file_type TEXT,
    max_download_count INTEGER NOT NULL,
    download_count INTEGER NOT NULL,
    expire_time TEXT,
    is_valid INTEGER NOT NULL DEFAULT 1,
    created_at TEXT,
    last_download_at TEXT
);

CREATE TABLE IF NOT EXISTS trash_records (
    trash_id TEXT PRIMARY KEY,
    seq INTEGER NOT NULL,
    type TEXT NOT NULL,
    file_id TEXT,
    name TEXT,
    bucket TEXT,
    project TEXT,
    trashed_name TEXT,
    size INTEGER NOT NULL,
    files INTEGER NOT NULL,
    md5 TEXT,
    extension TEXT,
    file_type TEXT,
    trash_reason TEXT,
    deleted_at TEXT,
    is_delete INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS big_file_sessions (
    upload_id TEXT PRIMARY KEY,
    version INTEGER NOT NULL,
    file_name TEXT NOT NULL,
    size INTEGER NOT NULL,
    chunk_size INTEGER NOT NULL,
    total_chunks INTEGER NOT NULL,
    md5 TEXT NOT NULL DEFAULT '',
    bucket TEXT NOT NULL,
    project TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS id_counters (
    kind TEXT PRIMARY KEY,
    last_id TEXT NOT NULL
);
