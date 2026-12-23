//! Persistence-only models; none are exposed through application ports.
pub mod device {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "device_registration")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub device_uuid: String,
        pub label_ciphertext: Vec<u8>,
        pub architecture_ciphertext: Vec<u8>,
        pub key_sha256: Vec<u8>,
        pub csr_sha256: Vec<u8>,
        pub status: i32,
        pub revision: i64,
        pub os: i32,
        pub temporary_until_ms: Option<i64>,
        pub temporary_connected: bool,
        pub terminal_limit: i32,
        pub client_version: Option<String>,
        pub release_channel: Option<String>,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod grant {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "access_grant")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub issuer: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub subject: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub device_uuid: String,
        pub active: bool,
        pub control_enabled: bool,
        pub alias: Option<String>,
        pub alias_key: Option<String>,
        pub relink_allowed: bool,
        pub incarnation: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
pub mod audit {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "audit_event")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub audit_uuid: String,
        pub recorded_unix_ms: i64,
        pub issuer: String,
        pub subject: String,
        pub device_uuid: String,
        pub kind: String,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

pub mod activity {
    use sea_orm::entity::prelude::*;
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "operation_activity")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub activity_uuid: String,
        pub recorded_unix_ms: i64,
        pub issuer: String,
        pub subject: String,
        pub device_uuid: Option<String>,
        pub operation: String,
        pub outcome: String,
        pub duration_ms: i64,
    }
    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}
