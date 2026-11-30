package com.mirukusora26.sbe.academic;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.academics.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.StatusRuntimeException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import static com.mirukusora26.sbe.web.JsonInput.requireInt;
import static com.mirukusora26.sbe.web.JsonInput.requireLong;
import static com.mirukusora26.sbe.web.JsonInput.requireString;
import static org.springframework.http.HttpMethod.*;

/** 학사 등록과 학생 배정에 관한 HTTP 요청을 학적 gRPC 서비스에 전달한다. */
@RestController
public class AcademicController {
    /** 학사 사용자 생성 경로. */
    private static final String USERS = "/academic/users";
    /** 사용자 ID별 학사 프로필 조회 경로. */
    private static final String PROFILE = USERS + "/{userId}";
    /** 학년도 등록 경로. */
    private static final String YEARS = "/academic/years";
    /** 특정 학년도의 학기 등록 경로. */
    private static final String SEMESTERS = YEARS + "/{year}/semesters";
    /** 특정 학년도의 학급 등록 경로. */
    private static final String CLASSES = YEARS + "/{year}/classes";
    /** 학생과 학년도를 함께 식별하는 학적 경로의 공통 부분. */
    private static final String STUDENT_YEAR = "/academic/students/{studentId}/years/{year}";
    /** 학생의 해당 학년도 반 배정 변경 경로. */
    private static final String PLACEMENT = STUDENT_YEAR + "/placement";
    /** 휴학·전학 등 학적 상태 변경 경로. */
    private static final String STATUS = STUDENT_YEAR + "/status";
    /** 현재 배정과 구분해 과거 배정 이력을 조회하는 경로. */
    private static final String HISTORY = STUDENT_YEAR + "/placements";

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(GET, PROFILE), paths.matcher(GET, HISTORY)};
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(POST, USERS), paths.matcher(POST, YEARS),
                paths.matcher(POST, SEMESTERS), paths.matcher(POST, CLASSES), paths.matcher(PUT, PLACEMENT), paths.matcher(PUT, STATUS)};
    }

    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final AcademicsGrpc.AcademicsBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * 공유 gRPC 채널로 학적 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    AcademicController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AcademicsGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    /**
     * 현재 요청의 인증 정보를 학적 서비스 호출에 붙인다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 호출자 정보와 제한 시간이 적용된 학적 스텁
     */
    private AcademicsGrpc.AcademicsBlockingStub caller(String bearer) {
        return gateway.forSession(stub, bearer);
    }

    /**
     * 학사 리소스를 새로 만든 뒤 클라이언트에 돌려주는 식별자다.
     *
     * @param id 대상 리소스 ID
     */
    record Created(long id) {}
    /**
     * 학적 수정 후 같은 학생의 다음 변경 요청에 필요한 등록 ID와 리비전이다.
     *
     * @param enrollmentId 대상 학생의 학적 등록 ID
     * @param revision 데이터의 변경 버전
     */
    record Saved(long enrollmentId, long revision) {}

    /**
     * 코어에서 발급한 학사 리소스 ID로 생성 응답을 만든다.
     *
     * @param result 코어가 반환한 RPC 응답
     * @return 새 리소스의 ID를 담은 HTTP 201 응답
     */
    private static ResponseEntity<Created> created(AcademicId result) {
        return ResponseEntity.status(HttpStatus.CREATED).body(new Created(result.getId()));
    }

    /**
     * 이름과 계정 유형 등 등록 정보를 코어에 전달해 학사 사용자를 생성한다.
     *
     * @param body {@code name}, {@code accountType}, {@code profileNumber} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 발급된 사용자 ID
     */
    @PostMapping(value = USERS, consumes = "application/json")
    ResponseEntity<Created> createUser(@RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var request = CreateUserRequest.newBuilder().setName(requireString(body.get("name")))
                .setAccountType(requireString(body.get("accountType"))).setProfileNumber(requireString(body.get("profileNumber")));
        return created(rpc.createUser(request.build()));
    }

    /**
     * 사용자의 계정 유형과 그에 해당하는 학사 프로필을 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 계정 기본 정보와, 등록된 경우 학생 번호 또는 교직원 번호
     */
    @GetMapping(PROFILE)
    ResponseEntity<ObjectNode> getProfile(@PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var profile = caller(bearer).getProfile(ProfileRequest.newBuilder().setUserId(userId).build());
        var result = json.createObjectNode().put("id", profile.getId()).put("name", profile.getName())
                .put("accountType", profile.getAccountType()).put("status", profile.getStatus())
                .put("version", profile.getVersion());
        if (profile.hasProfileNumber()) { result.put("profileNumber", profile.getProfileNumber()); }
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(result);
    }

    /**
     * 학년도의 시작일과 종료일을 등록한다.
     *
     * @param body {@code year}, {@code startDate}, {@code endDate} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 생성된 학년도의 식별자
     */
    @PostMapping(value = YEARS, consumes = "application/json")
    ResponseEntity<Created> createYear(@RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateYearRequest.newBuilder().setYear(requireInt(body.get("year")))
                .setStartDate(requireString(body.get("startDate"))).setEndDate(requireString(body.get("endDate")));
        return created(rpc.createYear(req.build()));
    }

    /**
     * 특정 학년도에 학기와 운영 기간을 등록한다.
     *
     * @param year 대상 학년도
     * @param body {@code number}, {@code startDate}, {@code endDate} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 생성된 학기의 식별자
     */
    @PostMapping(value = SEMESTERS, consumes = "application/json")
    ResponseEntity<Created> createSemester(@PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateSemesterRequest.newBuilder().setYear(year).setNumber(requireInt(body.get("number")))
                .setStartDate(requireString(body.get("startDate"))).setEndDate(requireString(body.get("endDate")));
        return created(rpc.createSemester(req.build()));
    }

    /**
     * 학년도에 속하는 학급과 선택한 담임 정보를 등록한다.
     *
     * @param year 대상 학년도
     * @param body {@code grade}, {@code number}, {@code name}, {@code homeroomTeacherId} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 생성된 학급의 식별자
     */
    @PostMapping(value = CLASSES, consumes = "application/json")
    ResponseEntity<Created> createClass(@PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateClassRequest.newBuilder().setYear(year)
                .setGrade(requireInt(body.get("grade"))).setNumber(requireInt(body.get("number")));
        if (body.hasNonNull("name")) { req.setName(requireString(body.get("name"))); }
        if (body.hasNonNull("homeroomTeacherId")) { req.setHomeroomTeacherId(requireLong(body.get("homeroomTeacherId"))); }
        return created(rpc.createClass(req.build()));
    }

    /**
     * 학생의 학년도별 반 배정을 저장할 때 요청에 담긴 기대 리비전을 전달한다.
     *
     * @param studentId 배정 또는 이력을 확인할 학생 ID
     * @param year 대상 학년도
     * @param body {@code classId}, {@code expectedRevision}, {@code effectiveDate}, {@code studentNumber} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 저장된 학적 ID와 새 리비전
     */
    @PutMapping(value = PLACEMENT, consumes = "application/json")
    ResponseEntity<Saved> place(@PathVariable long studentId, @PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = SetPlacementRequest.newBuilder().setStudentId(studentId).setYear(year)
                .setClassId(requireLong(body.get("classId"))).setExpectedRevision(requireLong(body.get("expectedRevision")))
                .setEffectiveDate(requireString(body.get("effectiveDate")));
        if (body.hasNonNull("studentNumber")) { req.setStudentNumber(requireInt(body.get("studentNumber"))); }
        var saved = rpc.setPlacement(req.build());
        return ResponseEntity.ok(new Saved(saved.getEnrollmentId(), saved.getRevision()));
    }

    /**
     * 학생의 학년도별 재학 상태 변경을 기대 리비전과 함께 요청한다.
     *
     * @param studentId 배정 또는 이력을 확인할 학생 ID
     * @param year 대상 학년도
     * @param body {@code expectedRevision}, {@code status}, {@code effectiveDate} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경된 학적 ID와 새 리비전
     */
    @PutMapping(value = STATUS, consumes = "application/json")
    ResponseEntity<Saved> changeStatus(@PathVariable long studentId, @PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = SetEnrollmentStatusRequest.newBuilder().setStudentId(studentId).setYear(year)
                .setExpectedRevision(requireLong(body.get("expectedRevision"))).setStatus(requireString(body.get("status")))
                .setEffectiveDate(requireString(body.get("effectiveDate")));
        var saved = rpc.setEnrollmentStatus(req.build());
        return ResponseEntity.ok(new Saved(saved.getEnrollmentId(), saved.getRevision()));
    }

    /**
     * 학생의 학년도별 배정 이력을 리비전 커서로 조회한다.
     *
     * @param studentId 배정 또는 이력을 확인할 학생 ID
     * @param year 대상 학년도
     * @param beforeRevision 이 리비전보다 이전의 기록을 읽기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 배정 이력 항목과 다음 페이지의 커서
     */
    @GetMapping(HISTORY)
    ResponseEntity<ObjectNode> listPlacements(@PathVariable long studentId, @PathVariable int year,
            @RequestParam(required = false) Long beforeRevision,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = ListPlacementsRequest.newBuilder().setStudentId(studentId).setYear(year);
        if (beforeRevision != null) { req.setBeforeRevision(beforeRevision); }
        var page = caller(bearer).listPlacements(req.build());
        var result = json.createObjectNode();
        var list = result.putArray("placements");
        for (var row : page.getPlacementsList()) {
            var item = list.addObject().put("revision", row.getRevision()).put("status", row.getStatus())
                    .put("recordedAt", row.getRecordedAt());
            // 선택적 필드는 값이 있을 때만 내보내야 미입력과 숫자 0이 구분된다.
            if (row.hasCorrectsRevision()) { item.put("correctsRevision", row.getCorrectsRevision()); }
            if (row.hasClassId()) { item.put("classId", row.getClassId()); }
            if (row.hasStudentNumber()) { item.put("studentNumber", row.getStudentNumber()); }
            if (row.hasEffectiveDate()) { item.put("effectiveDate", row.getEffectiveDate()); }
        }
        if (page.hasNextBeforeRevision()) { result.put("nextBeforeRevision", page.getNextBeforeRevision()); }
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(result);
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param error 코어 호출에서 발생한 gRPC 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> error(StatusRuntimeException error) {
        return switch (error.getStatus().getCode()) {
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "ACADEMIC_DUPLICATE");
            case FAILED_PRECONDITION -> ApiError.response(HttpStatus.CONFLICT, "ACADEMIC_STATE_CONFLICT");
            default -> ApiError.fromGrpc(error, "ACADEMIC_NOT_FOUND", "REVISION_CONFLICT");
        };
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalid() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
