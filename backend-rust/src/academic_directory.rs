use crate::{
    database::Database,
    rpc::school::{academic_directory_server::AcademicDirectory as DirectoryService, *},
    security_support::{bearer_hash, global_actor},
};
use chrono::NaiveDate;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status, metadata::MetadataMap};

mod batches;
mod catalog;
mod clubs;
mod placement;
#[cfg(test)]
mod tests;

pub(crate) struct AcademicDirectory {
    db: Database,
}
type Doc = Result<Response<SchoolDocument>, Status>;
type Actor = (i64, bool);
const MANAGE: &str = "core.academics.manage";

fn error(e: sqlx::Error) -> Status {
    match e.as_database_error().and_then(|d| d.code()).as_deref() {
        Some("23505") => Status::already_exists("이미 사용 중인 값입니다."),
        Some("23503" | "23P01") => {
            Status::failed_precondition("학사 데이터 참조 또는 기간이 충돌합니다.")
        }
        Some("23514" | "22001" | "22P02" | "22007" | "22008" | "22003") => invalid(),
        Some("40001" | "40P01") => Status::aborted("동시에 변경되었습니다. 다시 조회하세요."),
        _ => {
            crate::telemetry::log_db_error("academic.directory", None, None, &e);
            Status::internal("학사 데이터 처리 실패")
        }
    }
}
fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
fn missing() -> Status {
    Status::not_found("학사 데이터를 찾을 수 없습니다.")
}
fn denied() -> Status {
    Status::permission_denied("이 데이터에 접근할 권한이 없습니다.")
}
fn conflict() -> Status {
    Status::aborted("리비전이 변경되었습니다.")
}
fn input<T: DeserializeOwned>(s: &str) -> Result<T, Status> {
    serde_json::from_str(s).map_err(|_| invalid())
}
fn positive(id: i64) -> Result<i64, Status> {
    if id > 0 { Ok(id) } else { Err(invalid()) }
}
fn parse_date(s: &str) -> Result<NaiveDate, Status> {
    crate::academics::date(s)
}
fn page(mut items: Vec<Value>, key: &str) -> Value {
    let next = if items.len() > 50 {
        items.pop();
        items.last().and_then(|v| v[key].as_i64())
    } else {
        None
    };
    json!({"items":items,"nextAfterId":next})
}
async fn finish(tx: Transaction<'_, Postgres>, value: Value) -> Doc {
    tx.commit().await.map_err(error)?;
    Ok(Response::new(SchoolDocument {
        json: value.to_string(),
    }))
}
impl AcademicDirectory {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }
    async fn actor(
        &self,
        meta: &MetadataMap,
    ) -> Result<(Transaction<'_, Postgres>, Actor), Status> {
        let hash = bearer_hash(meta)?;
        let mut tx = self.db.pool().begin().await.map_err(error)?;
        let actor = global_actor(&mut tx, &hash, MANAGE).await?;
        Ok((tx, actor))
    }
    async fn manager(
        &self,
        meta: &MetadataMap,
    ) -> Result<(Transaction<'_, Postgres>, i64), Status> {
        let (mut tx, (actor, manager)) = self.actor(meta).await?;
        if !manager {
            return Err(denied());
        }
        sqlx::query("SELECT set_config('sbe.academic_actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *tx)
            .await
            .map_err(error)?;
        Ok((tx, actor))
    }
}

#[tonic::async_trait]
impl DirectoryService for AcademicDirectory {
    async fn get_placement(&self, r: Request<DirectoryPlacementRequest>) -> Doc {
        let (mut tx, actor) = self.actor(r.metadata()).await?;
        let v = placement::get(&mut tx, actor, r.into_inner()).await?;
        finish(tx, v).await
    }
    async fn get_roster(&self, r: Request<DirectoryRosterRequest>) -> Doc {
        let (mut tx, actor) = self.actor(r.metadata()).await?;
        let v = placement::roster(&mut tx, actor, r.into_inner()).await?;
        finish(tx, v).await
    }
    async fn read_catalog(&self, r: Request<SchoolCatalogRead>) -> Doc {
        let (mut tx, _) = self.actor(r.metadata()).await?;
        let v = catalog::read(&mut tx, r.into_inner()).await?;
        finish(tx, v).await
    }
    async fn save_catalog(&self, r: Request<SchoolCatalogWrite>) -> Doc {
        let (mut tx, _) = self.manager(r.metadata()).await?;
        let v = catalog::save(&mut tx, r.into_inner()).await?;
        finish(tx, v).await
    }
    async fn club_membership(&self, r: Request<ClubMembershipRequest>) -> Doc {
        let (mut tx, actor) = self.actor(r.metadata()).await?;
        let v = clubs::membership(&mut tx, actor, r.into_inner()).await?;
        finish(tx, v).await
    }
    async fn correct_placement(&self, r: Request<PlacementCorrectionRequest>) -> Doc {
        let (mut tx, actor) = self.manager(r.metadata()).await?;
        let r = r.into_inner();
        let v = placement::correct(
            &mut tx,
            actor,
            positive(r.enrollment_id)?,
            input(&r.fields_json)?,
        )
        .await?;
        finish(tx, v).await
    }
    async fn preview_batch(&self, r: Request<SchoolBatchPreview>) -> Doc {
        let (mut tx, actor) = self.manager(r.metadata()).await?;
        let v = batches::preview(&mut tx, actor, input(&r.into_inner().fields_json)?).await?;
        finish(tx, v).await
    }
    async fn apply_batch(&self, r: Request<SchoolBatchApply>) -> Doc {
        let (mut tx, actor) = self.manager(r.metadata()).await?;
        let id = r.into_inner().batch_id.parse().map_err(|_| invalid())?;
        let v = batches::apply(&mut tx, actor, id).await?;
        finish(tx, v).await
    }
}
