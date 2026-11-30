//! 학년도·학기·학급·부서·동아리를 같은 조회 형식으로 제공하고, 종류별 제약을 확인한 뒤 수정한다.

use super::*;

/// 요청의 정수 코드를 학사 목록 종류로 바꾸며 지정하지 않은 종류는 거부한다.
fn kind(code: i32) -> Result<SchoolCatalog, Status> {
    SchoolCatalog::try_from(code)
        .ok()
        .filter(|c| *c != SchoolCatalog::Unspecified)
        .ok_or_else(invalid)
}
/// 단건, 커서 목록, 현재 학년도·학기 조회를 구분한다. 목록 요청은 ID 순서로 다음 페이지를 계산한다.
pub(super) async fn read(db: &mut PgConnection, r: SchoolCatalogRead) -> Result<Value, Status> {
    let c = kind(r.catalog)?;
    if r.after_id < 0 || r.year.is_some_and(|y| !(1..=9999).contains(&y)) {
        return Err(invalid());
    }
    if r.current {
        if !matches!(c, SchoolCatalog::Years | SchoolCatalog::Semesters) || r.id.is_some() {
            return Err(invalid());
        }
        let mut rows:Vec<Value>=sqlx::query_scalar("SELECT value FROM academic_catalog WHERE catalog=$1 AND
            (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN start_date AND end_date ORDER BY start_date DESC LIMIT 2")
            .bind(c.as_str_name()).fetch_all(db).await.map_err(error)?;
        if rows.len() > 1 {
            return Err(Status::failed_precondition("현재 학사 일정이 겹칩니다."));
        }
        return rows.pop().ok_or_else(missing);
    }
    if let Some(id) = r.id {
        return item(db, c, positive(id)?).await;
    }
    let rows=sqlx::query_scalar("SELECT value FROM academic_catalog WHERE catalog=$1 AND id>$2 AND ($3::integer IS NULL OR year=$3) ORDER BY id LIMIT 51")
        .bind(c.as_str_name()).bind(r.after_id).bind(r.year).fetch_all(db).await.map_err(error)?;
    Ok(page(
        rows,
        if c == SchoolCatalog::Years {
            "year"
        } else {
            "id"
        },
    ))
}
/// 목록 종류와 식별자로 공통 학사 뷰에서 항목 하나를 읽는다. 결과가 없으면 조회 오류를 반환한다.
async fn item(db: &mut PgConnection, c: SchoolCatalog, id: i64) -> Result<Value, Status> {
    sqlx::query_scalar("SELECT value FROM academic_catalog WHERE catalog=$1 AND id=$2")
        .bind(c.as_str_name())
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(error)?
        .ok_or_else(missing)
}
/// JSON의 필수 문자열을 읽고 공백을 제거한 값의 길이와 제어 문자를 검사한다.
fn text<'a>(v: &'a Value, key: &str, max: usize) -> Result<&'a str, Status> {
    v[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control))
        .ok_or_else(invalid)
}
/// 키가 없거나 값이 JSON null이면 값 없음을 반환하고, 문자열은 필수 텍스트와 동일하게 검사한다.
fn optional_text<'a>(v: &'a Value, key: &str, max: usize) -> Result<Option<&'a str>, Status> {
    if v[key].is_null() {
        Ok(None)
    } else {
        text(v, key, max).map(Some)
    }
}
/// 참조 필드가 없거나 null이면 생략하고, 값이 있으면 양수 정수인지 확인한다.
fn optional_id(v: &Value, key: &str) -> Result<Option<i64>, Status> {
    if v[key].is_null() {
        Ok(None)
    } else {
        v[key]
            .as_i64()
            .and_then(|n| (n > 0).then_some(n))
            .ok_or_else(invalid)
            .map(Some)
    }
}
/// 담임·지도 교사로 지정한 ID의 활성 교사 프로필을 공유 잠금으로 확인한다.
async fn teacher(db: &mut PgConnection, id: Option<i64>) -> Result<(), Status> {
    if let Some(id) = id {
        sqlx::query("SELECT t.user_id FROM teacher_profiles t JOIN users u ON u.id=t.user_id WHERE t.user_id=$1 AND u.account_type='TEACHER' AND u.status='ACTIVE' FOR SHARE OF t,u")
            .bind(id).fetch_optional(db).await.map_err(error)?.ok_or_else(||Status::failed_precondition("활성 교사를 지정하세요."))?;
    }
    Ok(())
}
/// 자료 종류에 허용된 필드와 기대 리비전을 확인한 뒤 해당 저장 경로로 전달한다. 저장된 행을 다시 읽어 반환한다.
pub(super) async fn save(db: &mut PgConnection, r: SchoolCatalogWrite) -> Result<Value, Status> {
    use SchoolCatalog::*;
    let c = kind(r.catalog)?;
    let body: serde_json::Map<String, Value> = input(&r.fields_json)?;
    let fields: &[&str] = match c {
        Years | Semesters => &["startDate", "endDate", "status"],
        Classes => &[
            "grade",
            "number",
            "name",
            "homeroomTeacherId",
            "departmentId",
        ],
        Departments => &["code", "name", "type", "description", "active"],
        Clubs => &["code", "name", "advisorId", "description", "active"],
        Unspecified => return Err(invalid()),
    };
    if body
        .keys()
        .any(|k| !fields.contains(&k.as_str()) && k != "expectedRevision")
        || !body.keys().any(|k| fields.contains(&k.as_str()))
    {
        return Err(invalid());
    }
    let mut v = json!({"active":true,"type":"ACADEMIC"});
    let expected = if let Some(id) = r.id {
        v = item(db, c, positive(id)?).await?;
        let rev = body
            .get("expectedRevision")
            .and_then(Value::as_i64)
            .filter(|v| *v > 0)
            .ok_or_else(invalid)?;
        if v["revision"].as_i64() != Some(rev) {
            return Err(conflict());
        }
        rev
    } else {
        if !matches!(c, Departments | Clubs) || body.contains_key("expectedRevision") {
            return Err(invalid());
        }
        0
    };
    for (k, x) in body {
        v[k] = x;
    }
    let id = match c {
        Years | Semesters => period(db, c, &v, expected).await?,
        Classes => {
            let id = r.id.ok_or_else(invalid)?;
            let homeroom = optional_id(&v, "homeroomTeacherId")?;
            teacher(db, homeroom).await?;
            let grade = v["grade"]
                .as_i64()
                .filter(|g| (1..=3).contains(g))
                .ok_or_else(invalid)? as i16;
            let number = v["number"]
                .as_i64()
                .filter(|g| (1..=65535).contains(g))
                .ok_or_else(invalid)? as i32;
            sqlx::query_scalar("UPDATE school_classes SET grade=$3,class_number=$4,name=$5,homeroom_teacher_id=$6,department_id=$7 WHERE id=$1 AND revision=$2 RETURNING id")
                .bind(id).bind(expected).bind(grade).bind(number).bind(optional_text(&v,"name",100)?)
                .bind(homeroom).bind(optional_id(&v,"departmentId")?).fetch_optional(&mut *db).await.map_err(error)?.ok_or_else(conflict)?
        }
        Departments | Clubs => organization(db, c, r.id, expected, &v).await?,
        _ => return Err(invalid()),
    };
    item(db, c, id).await
}
/// 학년도와 학기의 날짜 범위 및 상태를 갱신한다. 학년도 밖으로 벗어나는 학기나 기존 학적, 겹치는 기간은 거부한다.
async fn period(
    db: &mut PgConnection,
    c: SchoolCatalog,
    v: &Value,
    rev: i64,
) -> Result<i64, Status> {
    let start = parse_date(text(v, "startDate", 10)?)?;
    let end = parse_date(text(v, "endDate", 10)?)?;
    let status = text(v, "status", 20)?;
    if start >= end || !matches!(status, "PLANNED" | "ACTIVE" | "COMPLETED") {
        return Err(invalid());
    }
    let year = v["year"].as_i64().ok_or_else(invalid)? as i32;
    if c == SchoolCatalog::Years {
        crate::academics::validate_year_period(db, year, start, end).await?;
    }
    let (ys, ye): (NaiveDate, NaiveDate) =
        sqlx::query_as("SELECT start_date,end_date FROM academic_years WHERE year=$1 FOR UPDATE")
            .bind(year)
            .fetch_one(&mut *db)
            .await
            .map_err(error)?;
    if c == SchoolCatalog::Years {
        let outside:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM semesters WHERE academic_year=$1 AND (start_date<$2 OR end_date>$3))
            OR EXISTS(SELECT 1 FROM enrollments e JOIN academic_effective_placements h ON h.enrollment_id=e.id WHERE e.academic_year=$1 AND (h.effective_date<$2 OR h.effective_date>$3))")
            .bind(year).bind(start).bind(end).fetch_one(&mut *db).await.map_err(error)?;
        if outside {
            return Err(Status::failed_precondition(
                "기존 학기 또는 학적의 적용일을 포함해야 합니다.",
            ));
        }
        sqlx::query_scalar("UPDATE academic_years SET start_date=$3,end_date=$4,status=$5::academic_years_status_type WHERE year=$1 AND revision=$2 RETURNING year::bigint")
            .bind(year).bind(rev).bind(start).bind(end).bind(status).fetch_optional(db).await.map_err(error)?.ok_or_else(conflict)
    } else {
        if start < ys || end > ye {
            return Err(invalid());
        }
        let number = v["number"].as_i64().ok_or_else(invalid)? as i16;
        let overlap: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM semesters WHERE academic_year=$1 AND
           ((semester_number<$2 AND end_date>=$3) OR (semester_number>$2 AND start_date<=$4)))",
        )
        .bind(year)
        .bind(number)
        .bind(start)
        .bind(end)
        .fetch_one(&mut *db)
        .await
        .map_err(error)?;
        if overlap {
            return Err(Status::failed_precondition("다른 학기와 기간이 겹칩니다."));
        }
        sqlx::query_scalar("UPDATE semesters SET start_date=$3,end_date=$4,status=$5::semesters_status_type WHERE id=$1 AND revision=$2 RETURNING id")
            .bind(v["id"].as_i64().ok_or_else(invalid)?).bind(rev).bind(start).bind(end).bind(status)
            .fetch_optional(db).await.map_err(error)?.ok_or_else(conflict)
    }
}
/// 부서 또는 동아리를 등록·수정한다. 기존 자료는 기대 리비전을 조건에 넣어 동시 변경을 감지한다.
async fn organization(
    db: &mut PgConnection,
    c: SchoolCatalog,
    id: Option<i64>,
    rev: i64,
    v: &Value,
) -> Result<i64, Status> {
    let code = text(v, "code", 32)?;
    let name = text(v, "name", 100)?;
    let desc = optional_text(v, "description", 2000)?;
    let active = v["active"].as_bool().ok_or_else(invalid)?;
    let row:Option<i64>=if c==SchoolCatalog::Departments{
        let ty=text(v,"type",32)?;
        if !matches!(ty,"ACADEMIC"|"ADMINISTRATIVE"|"OTHER"){return Err(invalid());}
        if let Some(id)=id {
            sqlx::query_scalar("UPDATE departments SET code=$1,name=$2,description=$3,is_active=$4,department_type=$5::departments_department_type WHERE id=$6 AND revision=$7 RETURNING id")
                .bind(code).bind(name).bind(desc).bind(active).bind(ty).bind(id).bind(rev).fetch_optional(db).await
        }else{
            sqlx::query_scalar("INSERT INTO departments(code,name,description,is_active,department_type) VALUES($1,$2,$3,$4,$5::departments_department_type) RETURNING id")
                .bind(code).bind(name).bind(desc).bind(active).bind(ty).fetch_optional(db).await
        }
    }else{
        let advisor=optional_id(v,"advisorId")?;
        teacher(db,advisor).await?;
        if let Some(id)=id{
            sqlx::query_scalar("UPDATE school_clubs SET code=$1,name=$2,description=$3,is_active=$4,advisor_id=$5 WHERE id=$6 AND revision=$7 RETURNING id")
                .bind(code).bind(name).bind(desc).bind(active).bind(advisor).bind(id).bind(rev).fetch_optional(db).await
        }else{
            sqlx::query_scalar("INSERT INTO school_clubs(code,name,description,is_active,advisor_id) VALUES($1,$2,$3,$4,$5) RETURNING id")
                .bind(code).bind(name).bind(desc).bind(active).bind(advisor).fetch_optional(db).await
        }
    }.map_err(error)?;
    row.ok_or_else(conflict)
}
