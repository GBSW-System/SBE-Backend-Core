package com.mirukusora26.sbe;

import com.mirukusora26.sbe.grpc.academics.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import static org.springframework.http.HttpMethod.*;

@RestController
class AcademicController {
    private static final String USERS = "/academic/users";
    private static final String PROFILE = USERS + "/{userId}";
    private static final String YEARS = "/academic/years";
    private static final String SEMESTERS = YEARS + "/{year}/semesters";
    private static final String CLASSES = YEARS + "/{year}/classes";
    private static final String STUDENT_YEAR = "/academic/students/{studentId}/years/{year}";
    private static final String PLACEMENT = STUDENT_YEAR + "/placement";
    private static final String STATUS = STUDENT_YEAR + "/status";
    private static final String HISTORY = STUDENT_YEAR + "/placements";

    static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(GET, PROFILE), paths.matcher(GET, HISTORY)};
    }

    static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(POST, USERS), paths.matcher(POST, YEARS),
                paths.matcher(POST, SEMESTERS), paths.matcher(POST, CLASSES), paths.matcher(PUT, PLACEMENT), paths.matcher(PUT, STATUS)};
    }

    private final AcademicsGrpc.AcademicsBlockingStub stub;
    private final GatewayRpc gateway;
    private final JsonMapper json;

    AcademicController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AcademicsGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    private AcademicsGrpc.AcademicsBlockingStub caller(String bearer) {
        return gateway.forSession(stub, bearer);
    }

    record Created(long id) {}
    record Saved(long enrollmentId, long revision) {}

    private static ResponseEntity<Created> created(AcademicId result) {
        return ResponseEntity.status(HttpStatus.CREATED).body(new Created(result.getId()));
    }

    // JSON 정수와 문자열을 구분한다. 소수점이나 long 범위를 넘는 리비전을 반올림하지 않는다.
    private static long integer(ObjectNode body, String key) {
        JsonNode value = body.get(key);
        if (value == null || !value.isIntegralNumber() || !value.canConvertToLong()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.longValue();
    }

    private static int smallInteger(ObjectNode body, String key) {
        long value = integer(body, key);
        if (value < Integer.MIN_VALUE || value > Integer.MAX_VALUE) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return (int) value;
    }

    private static String string(ObjectNode body, String key) {
        JsonNode value = body.get(key);
        if (value == null || !value.isString()) { throw Status.INVALID_ARGUMENT.asRuntimeException(); }
        return value.stringValue();
    }

    @PostMapping(value = USERS, consumes = "application/json")
    ResponseEntity<Created> createUser(@RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var request = CreateUserRequest.newBuilder().setName(string(body, "name"))
                .setAccountType(string(body, "accountType")).setProfileNumber(string(body, "profileNumber"));
        return created(rpc.createUser(request.build()));
    }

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

    @PostMapping(value = YEARS, consumes = "application/json")
    ResponseEntity<Created> createYear(@RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateYearRequest.newBuilder().setYear(smallInteger(body, "year"))
                .setStartDate(string(body, "startDate")).setEndDate(string(body, "endDate"));
        return created(rpc.createYear(req.build()));
    }

    @PostMapping(value = SEMESTERS, consumes = "application/json")
    ResponseEntity<Created> createSemester(@PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateSemesterRequest.newBuilder().setYear(year).setNumber(smallInteger(body, "number"))
                .setStartDate(string(body, "startDate")).setEndDate(string(body, "endDate"));
        return created(rpc.createSemester(req.build()));
    }

    @PostMapping(value = CLASSES, consumes = "application/json")
    ResponseEntity<Created> createClass(@PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateClassRequest.newBuilder().setYear(year)
                .setGrade(smallInteger(body, "grade")).setNumber(smallInteger(body, "number"));
        if (body.hasNonNull("name")) { req.setName(string(body, "name")); }
        if (body.hasNonNull("homeroomTeacherId")) { req.setHomeroomTeacherId(integer(body, "homeroomTeacherId")); }
        return created(rpc.createClass(req.build()));
    }

    @PutMapping(value = PLACEMENT, consumes = "application/json")
    ResponseEntity<Saved> place(@PathVariable long studentId, @PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = SetPlacementRequest.newBuilder().setStudentId(studentId).setYear(year)
                .setClassId(integer(body, "classId")).setExpectedRevision(integer(body, "expectedRevision"))
                .setEffectiveDate(string(body, "effectiveDate"));
        if (body.hasNonNull("studentNumber")) { req.setStudentNumber(smallInteger(body, "studentNumber")); }
        var saved = rpc.setPlacement(req.build());
        return ResponseEntity.ok(new Saved(saved.getEnrollmentId(), saved.getRevision()));
    }

    @PutMapping(value = STATUS, consumes = "application/json")
    ResponseEntity<Saved> changeStatus(@PathVariable long studentId, @PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = SetEnrollmentStatusRequest.newBuilder().setStudentId(studentId).setYear(year)
                .setExpectedRevision(integer(body, "expectedRevision")).setStatus(string(body, "status"))
                .setEffectiveDate(string(body, "effectiveDate"));
        var saved = rpc.setEnrollmentStatus(req.build());
        return ResponseEntity.ok(new Saved(saved.getEnrollmentId(), saved.getRevision()));
    }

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
            if (row.hasCorrectsRevision()) { item.put("correctsRevision", row.getCorrectsRevision()); }
            if (row.hasClassId()) { item.put("classId", row.getClassId()); }
            if (row.hasStudentNumber()) { item.put("studentNumber", row.getStudentNumber()); }
            if (row.hasEffectiveDate()) { item.put("effectiveDate", row.getEffectiveDate()); }
        }
        if (page.hasNextBeforeRevision()) { result.put("nextBeforeRevision", page.getNextBeforeRevision()); }
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(result);
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> error(StatusRuntimeException error) {
        return switch (error.getStatus().getCode()) {
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "ACADEMIC_DUPLICATE");
            case FAILED_PRECONDITION -> ApiError.response(HttpStatus.CONFLICT, "ACADEMIC_STATE_CONFLICT");
            default -> ApiError.fromGrpc(error, "ACADEMIC_NOT_FOUND", "REVISION_CONFLICT");
        };
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalid() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
