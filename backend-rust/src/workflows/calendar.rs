use super::*;

type EventRow = (
    i64,
    i64,
    Option<i64>,
    String,
    String,
    OffsetDateTime,
    OffsetDateTime,
    String,
    Option<i64>,
    Option<i64>,
    bool,
    OffsetDateTime,
);

fn event(r: EventRow) -> CalendarEvent {
    let (
        id,
        revision,
        source_service_id,
        title,
        description,
        start,
        end,
        audience,
        class_id,
        user_id,
        cancelled,
        changed,
    ) = r;
    CalendarEvent {
        id,
        revision,
        source_service_id,
        changed_at_unix_seconds: changed.unix_timestamp(),
        event: Some(CalendarInput {
            title,
            description,
            start_at_unix_seconds: start.unix_timestamp(),
            end_at_unix_seconds: end.unix_timestamp(),
            audience,
            class_id,
            user_id,
            cancelled,
        }),
    }
}

pub(super) async fn list(
    db: &mut PgConnection,
    user: i64,
    q: CalendarQuery,
) -> Result<CalendarPage, Status> {
    let (from, until) = period(q.from_unix_seconds, q.until_unix_seconds)?;
    let class_id = class_for_user(db, user).await?;
    let rows: Vec<EventRow> = sqlx::query_as(
        "SELECT e.id,e.revision,e.source_service_id,e.title,e.description,e.start_at,e.end_at,
                e.audience,e.class_id,e.user_id,e.cancelled,e.changed_at
         FROM calendar_events e
         WHERE NOT e.cancelled AND e.start_at<$2 AND e.end_at>$1 AND ($5::bigint IS NULL OR e.id<$5)
            AND (e.audience='SCHOOL' OR e.user_id=$3 OR e.class_id=$4 OR EXISTS (
                SELECT FROM school_classes c JOIN academic_years y ON y.year=c.academic_year
                WHERE c.id=e.class_id AND c.homeroom_teacher_id=$3
                  AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date))
            AND (e.source_service_id IS NULL OR EXISTS (
                SELECT FROM services s JOIN service_roster_scopes a ON a.service_id=s.id AND a.class_id=e.class_id
                WHERE s.id=e.source_service_id AND s.status='ACTIVE'))
         ORDER BY e.id DESC LIMIT 21",
    ).bind(from).bind(until).bind(user).bind(class_id).bind(before(q.before_id)?)
     .fetch_all(db).await.map_err(db_error)?;
    let (rows, next_before_id) = page(rows, |r| r.0);
    Ok(CalendarPage {
        items: rows.into_iter().map(event).collect(),
        next_before_id,
    })
}

/// 운영 API는 취소된 일정도 포함하되, 서비스 계정에는 자신의 현재 승인 학급만 보여준다.
pub(super) async fn list_managed(
    db: &mut PgConnection,
    source: Option<i64>,
    q: CalendarQuery,
) -> Result<CalendarPage, Status> {
    let (from, until) = period(q.from_unix_seconds, q.until_unix_seconds)?;
    let rows: Vec<EventRow> = sqlx::query_as(
        "SELECT e.id,e.revision,e.source_service_id,e.title,e.description,e.start_at,e.end_at,
                e.audience,e.class_id,e.user_id,e.cancelled,e.changed_at
         FROM calendar_events e WHERE e.start_at<$2 AND e.end_at>$1 AND ($4::bigint IS NULL OR e.id<$4)
           AND ($3::bigint IS NULL OR (e.source_service_id=$3 AND EXISTS (
               SELECT FROM service_roster_scopes a WHERE a.service_id=$3 AND a.class_id=e.class_id)))
         ORDER BY e.id DESC LIMIT 21",
    ).bind(from).bind(until).bind(source).bind(before(q.before_id)?).fetch_all(db).await.map_err(db_error)?;
    let (rows, next_before_id) = page(rows, |r| r.0);
    Ok(CalendarPage {
        items: rows.into_iter().map(event).collect(),
        next_before_id,
    })
}

/// 서비스 일정은 승인받은 학급에 한하며 승인 철회와 저장을 공유 잠금으로 정렬한다.
async fn approved_class(db: &mut PgConnection, source: i64, class_id: i64) -> Result<(), Status> {
    sqlx::query_scalar::<_, i64>(
        "SELECT class_id FROM service_roster_scopes WHERE service_id=$1 AND class_id=$2 FOR SHARE",
    )
    .bind(source)
    .bind(class_id)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::permission_denied("승인된 학급의 일정만 관리할 수 있습니다."))?;
    Ok(())
}

pub(super) async fn save(
    db: &mut PgConnection,
    source: Option<i64>,
    q: CalendarSave,
) -> Result<CalendarEvent, Status> {
    let input = q.event.ok_or_else(invalid)?;
    let title = text(&input.title, 100, true)?;
    let description = text(&input.description, 2000, false)?;
    let (start, end) = period(input.start_at_unix_seconds, input.end_at_unix_seconds)?;
    let audience = input.audience.as_str();
    let class_id = input.class_id.map(positive).transpose()?;
    let user_id = input.user_id.map(positive).transpose()?;
    match (audience, class_id, user_id) {
        ("SCHOOL", None, None) | ("CLASS", Some(_), None) | ("USER", None, Some(_)) => {}
        _ => return Err(invalid()),
    }
    if let Some(service) = source {
        if audience != "CLASS" {
            return Err(Status::permission_denied(
                "서비스는 학급 일정만 등록할 수 있습니다.",
            ));
        }
        approved_class(db, service, class_id.ok_or_else(invalid)?).await?;
    }
    if let Some(target) = user_id {
        sqlx::query_scalar::<_, i64>(
            "SELECT id FROM users WHERE id=$1 AND status='ACTIVE' FOR SHARE",
        )
        .bind(target)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    }

    let row: EventRow = if let Some(id) = q.id {
        let desired = revision(q.expected_revision)?;
        // 서비스가 이미 다른 학급에 게시한 일정의 대상을 바꿀 수 없게 한다.
        let (current, old_class): (i64,Option<i64>) = sqlx::query_as(
            "SELECT revision,class_id FROM calendar_events WHERE id=$1 AND source_service_id IS NOT DISTINCT FROM $2 FOR UPDATE",
        ).bind(positive(id)?).bind(source).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(missing)?;
        if current != desired {
            return Err(conflict());
        }
        if source.is_some() && class_id != old_class {
            return Err(Status::permission_denied(
                "서비스 일정의 학급은 수정할 수 없습니다.",
            ));
        }
        sqlx::query_as(
            "UPDATE calendar_events SET title=$2,description=$3,start_at=$4,end_at=$5,audience=$6,class_id=$7,
                user_id=$8,cancelled=$9,revision=revision+1,changed_at=statement_timestamp() WHERE id=$1
             RETURNING id,revision,source_service_id,title,description,start_at,end_at,audience,class_id,user_id,cancelled,changed_at",
        ).bind(id).bind(title).bind(description).bind(start).bind(end).bind(audience).bind(class_id).bind(user_id)
         .bind(input.cancelled).fetch_one(&mut *db).await.map_err(db_error)?
    } else {
        if q.expected_revision.is_some() || input.cancelled {
            return Err(invalid());
        }
        sqlx::query_as(
            "INSERT INTO calendar_events(source_service_id,title,description,start_at,end_at,audience,class_id,user_id)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8)
             RETURNING id,revision,source_service_id,title,description,start_at,end_at,audience,class_id,user_id,cancelled,changed_at",
        ).bind(source).bind(title).bind(description).bind(start).bind(end).bind(audience).bind(class_id).bind(user_id)
         .fetch_one(&mut *db).await.map_err(db_error)?
    };
    sqlx::query(
        "INSERT INTO calendar_event_revisions(event_id,revision,title,description,start_at,end_at,audience,class_id,user_id,cancelled,changed_at)
         SELECT id,revision,title,description,start_at,end_at,audience,class_id,user_id,cancelled,changed_at
         FROM calendar_events WHERE id=$1",
    ).bind(row.0).execute(db).await.map_err(db_error)?;
    Ok(event(row))
}

pub(super) async fn history(
    db: &mut PgConnection,
    source: Option<i64>,
    q: WorkflowHistoryQuery,
) -> Result<CalendarPage, Status> {
    let id = positive(q.id)?;
    let class: (Option<i64>,) = sqlx::query_as(
        "SELECT class_id FROM calendar_events WHERE id=$1 AND ($2::bigint IS NULL OR source_service_id=$2)",
    ).bind(id).bind(source).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(missing)?;
    if let Some(service) = source {
        approved_class(db, service, class.0.ok_or_else(missing)?).await?;
    }
    let rows: Vec<EventRow> = sqlx::query_as(
        "SELECT e.id,r.revision,e.source_service_id,r.title,r.description,r.start_at,r.end_at,
                r.audience,r.class_id,r.user_id,r.cancelled,r.changed_at
         FROM calendar_events e JOIN calendar_event_revisions r ON r.event_id=e.id
         WHERE e.id=$1 AND ($2::bigint IS NULL OR r.revision<$2) ORDER BY r.revision DESC LIMIT 21",
    )
    .bind(id)
    .bind(before(q.before)?)
    .fetch_all(db)
    .await
    .map_err(db_error)?;
    let (rows, next_before_id) = page(rows, |r| r.1);
    Ok(CalendarPage {
        items: rows.into_iter().map(event).collect(),
        next_before_id,
    })
}
