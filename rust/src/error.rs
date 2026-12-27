// Public HTTP and IPC error catalog shared with the Java backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    InvalidArgument,
    NotFound,
    AlreadyExists,
    IoError,
    JsonParseError,
    ConfigError,
    JsonUnsupportedVersion,
    DirectoryCreateFailed,
    Unauthorized,
    TokenExpired,
    LoginFailed,
    ConfirmRequired,
    FileNameEmpty,
    FileNameInvalid,
    FileNameSeparator,
    FileNameReserved,
    FileNameTooLong,
    FileNameConflict,
    FileNameLikeId,
    UrlInvalid,
    DownloadFailed,
    DownloadTimeout,
    BucketNotFound,
    BucketAlreadyExists,
    BucketNameInvalid,
    ProjectNotFound,
    ProjectNameInvalid,
    ProjectAlreadyExists,
    SizeLimitExceeded,
    FileExistsByContent,
    TrashEntryNotFound,
    RestoreConflict,
    RestoreTargetMissing,
    NoCurrentBucket,
    NoCurrentProject,
    NoCurrentUser,
    PreviewUnsupported,
    UploadNotFound,
    UploadExpired,
    ChunkInvalid,
    UploadIncomplete,
    UploadTooMany,
    UploadMd5Mismatch,
    ShareNotFound,
    ShareExpired,
    ShareLimitExceeded,
    InternalError,
}
impl Code {
    pub fn details(self) -> (&'static str, u16, &'static str) {
        match self {
            Self::InvalidArgument => ("OSS-001", 400, "参数错误"),
            Self::NotFound => ("OSS-002", 404, "对象不存在"),
            Self::AlreadyExists => ("OSS-003", 409, "对象已存在"),
            Self::IoError => ("OSS-005", 500, "磁盘 IO 错误"),
            Self::JsonParseError => ("OSS-006", 400, "JSON 格式错误"),
            Self::ConfigError => ("OSS-008", 500, "配置错误"),
            Self::JsonUnsupportedVersion => ("OSS-011", 400, "JSON 数据版本不受支持"),
            Self::DirectoryCreateFailed => ("OSS-013", 500, "目录创建失败"),
            Self::Unauthorized => ("OSS-018", 401, "未认证"),
            Self::TokenExpired => ("OSS-019", 401, "登录令牌已过期"),
            Self::LoginFailed => ("OSS-020", 401, "账号或口令不正确"),
            Self::ConfirmRequired => ("OSS-016", 400, "该操作需要显式确认（force）"),
            Self::FileNameEmpty => ("OSS-100", 400, "文件名为空"),
            Self::FileNameInvalid => ("OSS-101", 400, "文件名包含非法字符"),
            Self::FileNameSeparator => ("OSS-102", 400, "文件名包含路径分隔符"),
            Self::FileNameReserved => ("OSS-103", 400, "文件名是 Windows 保留设备名"),
            Self::FileNameTooLong => ("OSS-104", 400, "文件名过长"),
            Self::FileNameConflict => ("OSS-105", 409, "文件名重复（内容不同），请修改文件名"),
            Self::FileNameLikeId => (
                "OSS-106",
                400,
                "文件名与文件标识同形（oss-file-YYYYMMDD-N）",
            ),
            Self::UrlInvalid => ("OSS-300", 400, "上传来源 URL 无效"),
            Self::DownloadFailed => ("OSS-301", 502, "下载上传来源失败"),
            Self::DownloadTimeout => ("OSS-302", 504, "下载上传来源超时"),
            Self::BucketNotFound => ("OSS-200", 404, "Bucket 不存在"),
            Self::BucketAlreadyExists => ("OSS-201", 409, "Bucket 已存在"),
            Self::BucketNameInvalid => ("OSS-202", 400, "Bucket 名称非法"),
            Self::ProjectNotFound => ("OSS-204", 404, "Project 不存在"),
            Self::ProjectNameInvalid => ("OSS-205", 400, "Project 名称非法"),
            Self::ProjectAlreadyExists => ("OSS-206", 409, "Project 已存在"),
            Self::SizeLimitExceeded => ("OSS-303", 413, "超过上传上限"),
            Self::FileExistsByContent => ("OSS-304", 409, "文件已存在（内容相同）"),
            Self::TrashEntryNotFound => ("OSS-400", 404, "回收站条目不存在"),
            Self::RestoreConflict => ("OSS-401", 409, "恢复目标已存在（不覆盖、不改名）"),
            Self::RestoreTargetMissing => {
                ("OSS-402", 409, "原 Bucket 或 Project 已不存在，无法恢复")
            }
            Self::NoCurrentBucket => ("OSS-305", 400, "未设置当前 Bucket"),
            Self::NoCurrentProject => ("OSS-306", 400, "未设置当前 Project"),
            Self::NoCurrentUser => ("OSS-604", 500, "未设置当前用户"),
            Self::PreviewUnsupported => ("OSS-701", 415, "该文件类型不支持预览"),
            Self::UploadNotFound => ("OSS-600", 404, "上传会话不存在"),
            Self::UploadExpired => ("OSS-601", 410, "上传会话已过期"),
            Self::ChunkInvalid => ("OSS-602", 400, "分片无效或大小不匹配"),
            Self::UploadIncomplete => ("OSS-603", 400, "分片不完整"),
            Self::UploadTooMany => ("OSS-604", 429, "同时进行的上传会话过多"),
            Self::UploadMd5Mismatch => ("OSS-605", 400, "文件 MD5 校验失败"),
            Self::ShareNotFound => ("OSS-500", 404, "分享链接不存在或已失效"),
            Self::ShareExpired => ("OSS-501", 410, "分享链接已过期"),
            Self::ShareLimitExceeded => ("OSS-502", 410, "分享下载次数已用完"),
            Self::InternalError => ("OSS-800", 500, "服务内部错误"),
        }
    }
}
use serde_json::{Value, json};
#[derive(Debug)]
pub struct Error {
    pub code: Code,
    pub message: String,
}
pub type Result<T> = std::result::Result<T, Error>;

impl Code {
    pub fn with(self, message: impl Into<String>) -> Error {
        Error {
            code: self,
            message: message.into(),
        }
    }
}
impl From<Code> for Error {
    fn from(code: Code) -> Self {
        code.with(code.details().2)
    }
}
impl Error {
    pub fn json(&self) -> Value {
        json!({"code":self.code.details().0,"message":self.message})
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        eprintln!("I/O {e}");
        Code::IoError.into()
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        eprintln!("SQLite {e}");
        Code::IoError.into()
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code.details().0, self.message)
    }
}
impl std::error::Error for Error {}
