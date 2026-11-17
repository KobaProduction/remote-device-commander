//! Versioned portable migrations; automatic schema synchronization is never used.
use sea_orm_migration::prelude::*;
pub struct Migrator;
#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(M0001)]
    }
}
async fn create_audit_event_table(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    manager
        .create_table(
            Table::create()
                .table(Alias::new("audit_event"))
                .col(
                    ColumnDef::new(Alias::new("audit_uuid"))
                        .string_len(36)
                        .not_null()
                        .primary_key(),
                )
                .col(
                    ColumnDef::new(Alias::new("recorded_unix_ms"))
                        .big_integer()
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("issuer"))
                        .string_len(2048)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("subject"))
                        .string_len(255)
                        .not_null(),
                )
                .col(
                    ColumnDef::new(Alias::new("device_uuid"))
                        .string_len(36)
                        .not_null(),
                )
                .col(ColumnDef::new(Alias::new("kind")).string_len(32).not_null())
                .to_owned(),
        )
        .await?;
    Ok(())
}

#[derive(DeriveMigrationName)]
struct M0001;
#[async_trait::async_trait]
impl MigrationTrait for M0001 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("device_registration"))
                    .col(
                        ColumnDef::new(Alias::new("device_uuid"))
                            .string_len(36)
                            .not_null()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("label_ciphertext"))
                            .binary()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("key_sha256")).binary().not_null())
                    .col(ColumnDef::new(Alias::new("csr_sha256")).binary().not_null())
                    .col(ColumnDef::new(Alias::new("status")).integer().not_null())
                    .col(
                        ColumnDef::new(Alias::new("revision"))
                            .big_integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("os")).integer().not_null())
                    .col(
                        ColumnDef::new(Alias::new("architecture_ciphertext"))
                            .binary()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("access_grant"))
                    .col(
                        ColumnDef::new(Alias::new("issuer"))
                            .string_len(2048)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("subject"))
                            .string_len(255)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Alias::new("device_uuid"))
                            .string_len(36)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Alias::new("active")).boolean().not_null())
                    .primary_key(
                        Index::create()
                            .col(Alias::new("issuer"))
                            .col(Alias::new("subject"))
                            .col(Alias::new("device_uuid")),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_access_device")
                            .from(Alias::new("access_grant"), Alias::new("device_uuid"))
                            .to(Alias::new("device_registration"), Alias::new("device_uuid")),
                    )
                    .to_owned(),
            )
            .await?;
        create_audit_event_table(manager).await?;
        Ok(())
    }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["audit_event", "access_grant", "device_registration"] {
            manager
                .drop_table(Table::drop().table(Alias::new(table)).to_owned())
                .await?;
        }
        Ok(())
    }
}
