//! 서비스의 그룹 승인과 위임 교사의 현재 담당 범위가 겹치는 명단만 제공한다.
use super::*;

mod admin;
mod selection;
pub(super) use admin::*;
pub(super) use selection::*;

type Reply<T> = Result<Response<T>, Status>;
type Tx<'a> = Transaction<'a, Postgres>;
type GroupRow = (i64, String, String, i64);

fn invalid() -> Status {
    Status::invalid_argument("디렉터리 요청 형식 또는 범위가 잘못되었습니다.")
}
fn denied() -> Status {
    Status::permission_denied("현재 허용된 그룹 범위가 아닙니다.")
}
fn missing() -> Status {
    Status::not_found("대상을 찾을 수 없습니다.")
}

/// 배열은 집합으로 처리한다. 중복은 제거하지만 요청 크기는 제거 전에 검사한다.
fn ids(mut values: Vec<i64>, max: usize) -> Result<Vec<i64>, Status> {
    if values.len() > max || values.iter().any(|v| *v <= 0) {
        return Err(invalid());
    }
    values.sort_unstable();
    values.dedup();
    Ok(values)
}

fn page_size(after: i64, limit: i32) -> Result<i64, Status> {
    if after < 0 || !(0..=500).contains(&limit) {
        return Err(invalid());
    }
    Ok(if limit == 0 { 100 } else { i64::from(limit) })
}

fn group((group_id, kind, name, revision): GroupRow) -> DirectoryGroup {
    DirectoryGroup {
        group_id,
        kind,
        name,
        revision,
    }
}

/// 마지막으로 반환한 ID가 배타적 커서다. 뒤의 한 건은 다음 페이지 존재 확인에만 쓴다.
fn users(mut rows: Vec<(i64, String)>, limit: i64, selection: Option<Uuid>) -> DirectoryUsers {
    let next_after_id = (rows.len() > limit as usize).then(|| rows[limit as usize - 1].0);
    rows.truncate(limit as usize);
    DirectoryUsers {
        items: rows
            .into_iter()
            .map(|(user_id, name)| DirectoryUser { user_id, name })
            .collect(),
        next_after_id,
        selection_id: selection.map(|v| v.to_string()),
    }
}

/// 서비스 토큰으로 사용자를 대신할 수 없다. 위임 검증·접근 감사까지 같은 트랜잭션으로 처리한다.
async fn delegated<'a>(
    api: &'a SchoolBridge,
    metadata: &tonic::metadata::MetadataMap,
    token: String,
    scope: &str,
) -> Result<(Tx<'a>, Subject), Status> {
    let hash = bearer_hash(metadata)?;
    let mut tx = api.begin().await?;
    let subject = delegation::resolve(
        &mut tx,
        &hash,
        telemetry::request_id(metadata),
        &ResolveRequest {
            token,
            scope: scope.to_owned(),
            ..Default::default()
        },
    )
    .await?;
    Ok((tx, subject))
}

fn search_query(query: &str) -> Result<&str, Status> {
    if query.chars().count() > 100 || query.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(query.trim())
}

pub(in crate::school_bridge) async fn find_directory_groups(
    api: &SchoolBridge,
    request: Request<DirectorySearch>,
) -> Reply<DirectoryGroups> {
    let (metadata, _, r) = request.into_parts();
    let (mut tx, actor) = delegated(api, &metadata, r.token, "groups.teach").await?;
    let limit = page_size(r.after_id, r.limit)?;
    if r.group_id.is_some()
        || !matches!(
            r.kind.as_str(),
            "" | "CLASS" | "CLUB" | "DEPARTMENT" | "CUSTOM"
        )
    {
        return Err(invalid());
    }
    let mut rows: Vec<GroupRow> = sqlx::query_as(
        "SELECT group_id,kind,name,revision FROM directory_visible($1,$2)
        WHERE group_id>$3 AND ($4='' OR kind=$4)
        AND strpos(lower(name COLLATE \"C\"),lower($5 COLLATE \"C\"))>0
        ORDER BY group_id LIMIT $6",
    )
    .bind(actor.user_id)
    .bind(actor.service_id)
    .bind(r.after_id)
    .bind(r.kind)
    .bind(search_query(&r.query)?)
    .bind(limit + 1)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let next_after_id = (rows.len() > limit as usize).then(|| rows[limit as usize - 1].0);
    rows.truncate(limit as usize);
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(DirectoryGroups {
        items: rows.into_iter().map(group).collect(),
        next_after_id,
    }))
}

pub(in crate::school_bridge) async fn find_directory_users(
    api: &SchoolBridge,
    request: Request<DirectorySearch>,
) -> Reply<DirectoryUsers> {
    let (metadata, _, r) = request.into_parts();
    let (mut tx, actor) = delegated(api, &metadata, r.token, "groups.teach").await?;
    let limit = page_size(r.after_id, r.limit)?;
    if !r.kind.is_empty() || r.group_id.is_some_and(|v| v <= 0) {
        return Err(invalid());
    }
    let result: Vec<(bool, Option<i64>, Option<String>)> =
        sqlx::query_as(include_str!("directory/users.sql"))
            .bind(actor.user_id)
            .bind(actor.service_id)
            .bind(r.group_id)
            .bind(search_query(&r.query)?)
            .bind(r.after_id)
            .bind(limit + 1)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
    if !result.first().ok_or_else(denied)?.0 {
        return Err(denied());
    }
    let rows = result
        .into_iter()
        .filter_map(|(_, id, name)| id.zip(name))
        .collect();
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(users(rows, limit, None)))
}

pub(in crate::school_bridge) async fn resolve_directory_users(
    api: &SchoolBridge,
    request: Request<DirectoryIds>,
) -> Reply<DirectoryUsers> {
    let (metadata, _, r) = request.into_parts();
    let (mut tx, actor) = delegated(api, &metadata, r.token, "groups.teach").await?;
    let limit = page_size(r.after_id, r.limit)?;
    let targets = ids(r.user_ids, 500)?;
    if targets.is_empty() {
        return Err(invalid());
    }
    let mut rows: Vec<(i64, String)> = sqlx::query_as(
        "WITH allowed AS MATERIALIZED (SELECT group_id FROM directory_visible($1,$2))
       SELECT u.id,u.name FROM users u WHERE u.id=ANY($3) AND u.status='ACTIVE'
        AND EXISTS(SELECT FROM directory_groups_of(u.id) m JOIN allowed g USING(group_id))
        ORDER BY u.id",
    )
    .bind(actor.user_id)
    .bind(actor.service_id)
    .bind(&targets)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    if rows.len() != targets.len() {
        return Err(denied());
    }
    rows.retain(|(id, _)| *id > r.after_id);
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(users(rows, limit, None)))
}
