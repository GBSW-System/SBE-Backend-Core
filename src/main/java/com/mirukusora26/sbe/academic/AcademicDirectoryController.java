package com.mirukusora26.sbe.academic;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.school.v1.*;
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
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.util.ArrayList;
import java.util.Locale;
import java.util.function.Function;

import static org.springframework.http.HttpMethod.*;

@RestController
public class AcademicDirectoryController {
    private static final String ME = "/me/placement";
    private static final String PLACEMENT = "/academic/students/{studentId}/placement";
    private static final String ROSTER = "/academic/classes/{classId}/roster";
    private static final String CATALOG = "/academic/{catalog:years|semesters|classes|departments|clubs}";
    private static final String DETAIL = CATALOG + "/{id}";
    private static final String CURRENT = "/academic/{catalog:years|semesters}/current";
    private static final String HOMEROOM = "/academic/classes/{id}/homeroom";
    private static final String ORG = "/academic/{catalog:departments|clubs}";
    private static final String MEMBERSHIP = "/academic/clubs/{clubId}/years/{year}";
    private static final String APPLICATIONS = MEMBERSHIP + "/applications";
    private static final String MEMBERS = MEMBERSHIP + "/members";
    private static final String MEMBER = MEMBERS + "/{userId}";
    private static final String REJECTION = APPLICATIONS + "/{userId}/rejection";
    private static final String HISTORY = MEMBER + "/history";
    private static final String CORRECTIONS = "/academic/enrollments/{id}/corrections";
    private static final String PREVIEW = "/academic/batches/preview";
    private static final String APPLY = "/academic/batches/{id}/apply";

    public static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        var result = new ArrayList<RequestMatcher>();
        for (String path : new String[]{ME, PLACEMENT, ROSTER, CATALOG, DETAIL, CURRENT, MEMBERS, APPLICATIONS, HISTORY}) {
            result.add(p.matcher(GET, path));
        }
        return result.toArray(RequestMatcher[]::new);
    }

    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{p.matcher(PATCH, DETAIL), p.matcher(PUT, HOMEROOM), p.matcher(POST, ORG),
                p.matcher(POST, APPLICATIONS), p.matcher(POST, REJECTION), p.matcher(PUT, MEMBER), p.matcher(DELETE, MEMBER),
                p.matcher(POST, CORRECTIONS), p.matcher(POST, PREVIEW), p.matcher(POST, APPLY)};
    }

    private final AcademicDirectoryGrpc.AcademicDirectoryBlockingStub stub;
    private final GatewayRpc gateway;
    private final JsonMapper json;
    AcademicDirectoryController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = AcademicDirectoryGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    private ResponseEntity<JsonNode> call(String bearer, Function<AcademicDirectoryGrpc.AcademicDirectoryBlockingStub, SchoolDocument> action) {
        var response = action.apply(gateway.forSession(stub, bearer));
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(json.readTree(response.getJson()));
    }
    @GetMapping({ME, PLACEMENT})
    ResponseEntity<JsonNode> placement(@PathVariable(required = false) Long studentId, @RequestParam(required = false) String date,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = DirectoryPlacementRequest.newBuilder();
        if (studentId != null) req.setStudentId(studentId);
        if (date != null) req.setDate(date);
        return call(bearer, s -> s.getPlacement(req.build()));
    }
    @GetMapping(ROSTER)
    ResponseEntity<JsonNode> roster(@PathVariable long classId, @RequestParam(required = false) String date,
            @RequestParam(defaultValue = "0") long afterId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = DirectoryRosterRequest.newBuilder().setClassId(classId).setAfterStudentId(afterId);
        if (date != null) req.setDate(date);
        return call(bearer, s -> s.getRoster(req.build()));
    }
    private static SchoolCatalog catalog(String catalog) { return SchoolCatalog.valueOf(catalog.toUpperCase(Locale.ROOT)); }

    @GetMapping(CATALOG)
    ResponseEntity<JsonNode> list(@PathVariable String catalog, @RequestParam(required = false) Integer year,
            @RequestParam(defaultValue = "0") long afterId, @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogRead.newBuilder().setCatalog(catalog(catalog)).setAfterId(afterId);
        if (year != null) req.setYear(year);
        return call(bearer, s -> s.readCatalog(req.build()));
    }
    @GetMapping(DETAIL)
    ResponseEntity<JsonNode> detail(@PathVariable String catalog, @PathVariable long id,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogRead.newBuilder().setCatalog(catalog(catalog)).setId(id).build();
        return call(bearer, s -> s.readCatalog(req));
    }
    @GetMapping(CURRENT)
    ResponseEntity<JsonNode> current(@PathVariable String catalog, @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogRead.newBuilder().setCatalog(catalog(catalog)).setCurrent(true).build();
        return call(bearer, s -> s.readCatalog(req));
    }
    @PostMapping(ORG)
    ResponseEntity<JsonNode> create(@PathVariable String catalog, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogWrite.newBuilder().setCatalog(catalog(catalog)).setFieldsJson(fields.toString()).build();
        var result = call(bearer, s -> s.saveCatalog(req));
        return ResponseEntity.status(HttpStatus.CREATED).cacheControl(CacheControl.noStore()).body(result.getBody());
    }
    @PatchMapping(DETAIL)
    ResponseEntity<JsonNode> update(@PathVariable String catalog, @PathVariable long id, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = SchoolCatalogWrite.newBuilder().setCatalog(catalog(catalog)).setId(id).setFieldsJson(fields.toString()).build();
        return call(bearer, s -> s.saveCatalog(req));
    }
    @PutMapping(HOMEROOM)
    ResponseEntity<JsonNode> homeroom(@PathVariable long id, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        if (fields.size() != 2 || !fields.has("expectedRevision") || !fields.has("homeroomTeacherId")) {
            throw io.grpc.Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return update("classes", id, fields, bearer);
    }

    private ResponseEntity<JsonNode> membership(String bearer, long clubId, int year, Long user, MembershipAction action, long after) {
        var req = ClubMembershipRequest.newBuilder().setClubId(clubId).setYear(year).setAction(action).setAfterId(after);
        if (user != null) req.setUserId(user);
        return call(bearer, s -> s.clubMembership(req.build()));
    }

    @GetMapping(MEMBERS)
    ResponseEntity<JsonNode> members(@PathVariable long clubId, @PathVariable int year, @RequestParam(defaultValue = "0") long afterId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, null, MembershipAction.MEMBERS, afterId);
    }
    @GetMapping(APPLICATIONS)
    ResponseEntity<JsonNode> applications(@PathVariable long clubId, @PathVariable int year, @RequestParam(defaultValue = "0") long afterId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, null, MembershipAction.APPLICATIONS, afterId);
    }
    @PostMapping(APPLICATIONS)
    ResponseEntity<JsonNode> apply(@PathVariable long clubId, @PathVariable int year,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, null, MembershipAction.APPLY, 0);
    }
    @PutMapping(MEMBER)
    ResponseEntity<JsonNode> approve(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.APPROVE, 0);
    }
    @PostMapping(REJECTION)
    ResponseEntity<JsonNode> reject(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.REJECT, 0);
    }
    @DeleteMapping(MEMBER)
    ResponseEntity<JsonNode> leave(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.LEAVE, 0);
    }
    @GetMapping(HISTORY)
    ResponseEntity<JsonNode> history(@PathVariable long clubId, @PathVariable int year, @PathVariable long userId,
            @RequestParam(defaultValue = "0") long afterId, @RequestHeader(value = "Authorization", required = false) String bearer) {
        return membership(bearer, clubId, year, userId, MembershipAction.HISTORY, afterId);
    }
    @PostMapping(CORRECTIONS)
    ResponseEntity<JsonNode> correct(@PathVariable long id, @RequestBody ObjectNode fields,
            @RequestHeader(value = "Authorization", required = false) String bearer) {
        var req = PlacementCorrectionRequest.newBuilder().setEnrollmentId(id).setFieldsJson(fields.toString()).build();
        return call(bearer, s -> s.correctPlacement(req));
    }
    @PostMapping(PREVIEW)
    ResponseEntity<JsonNode> preview(@RequestBody ObjectNode fields, @RequestHeader(value = "Authorization", required = false) String bearer) {
        return call(bearer, s -> s.previewBatch(SchoolBatchPreview.newBuilder().setFieldsJson(fields.toString()).build()));
    }
    @PostMapping(APPLY)
    ResponseEntity<JsonNode> applyBatch(@PathVariable String id, @RequestHeader(value = "Authorization", required = false) String bearer) {
        return call(bearer, s -> s.applyBatch(SchoolBatchApply.newBuilder().setBatchId(id).build()));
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
    ResponseEntity<ApiError> invalid() { return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT"); }
}
