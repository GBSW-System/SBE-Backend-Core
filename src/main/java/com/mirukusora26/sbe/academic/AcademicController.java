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

@RestController
public class AcademicController {
    private static final String USERS = "/academic/users";
    private static final String PROFILE = USERS + "/{userId}";
    private static final String YEARS = "/academic/years";
    private static final String SEMESTERS = YEARS + "/{year}/semesters";
    private static final String CLASSES = YEARS + "/{year}/classes";
    private static final String STUDENT_YEAR = "/academic/students/{studentId}/years/{year}";
    private static final String PLACEMENT = STUDENT_YEAR + "/placement";
    private static final String STATUS = STUDENT_YEAR + "/status";
    private static final String HISTORY = STUDENT_YEAR + "/placements";

    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(GET, PROFILE), paths.matcher(GET, HISTORY)};
    }

    public static RequestMatcher[] writeMatchers() {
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

    @PostMapping(value = USERS, consumes = "application/json")
    ResponseEntity<Created> createUser(@RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var request = CreateUserRequest.newBuilder().setName(requireString(body.get("name")))
                .setAccountType(requireString(body.get("accountType"))).setProfileNumber(requireString(body.get("profileNumber")));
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
        var req = CreateYearRequest.newBuilder().setYear(requireInt(body.get("year")))
                .setStartDate(requireString(body.get("startDate"))).setEndDate(requireString(body.get("endDate")));
        return created(rpc.createYear(req.build()));
    }

    @PostMapping(value = SEMESTERS, consumes = "application/json")
    ResponseEntity<Created> createSemester(@PathVariable int year, @RequestBody ObjectNode body,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var rpc = caller(bearer);
        var req = CreateSemesterRequest.newBuilder().setYear(year).setNumber(requireInt(body.get("number")))
                .setStartDate(requireString(body.get("startDate"))).setEndDate(requireString(body.get("endDate")));
        return created(rpc.createSemester(req.build()));
    }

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
