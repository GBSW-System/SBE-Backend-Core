package com.mirukusora26.sbe.workflows;

import com.mirukusora26.sbe.grpc.workflows.v1.Application;
import com.mirukusora26.sbe.grpc.workflows.v1.ApplicationDecision;
import com.mirukusora26.sbe.grpc.workflows.v1.ApplicationHistoryEntry;
import com.mirukusora26.sbe.grpc.workflows.v1.ApplicationHistoryPage;
import com.mirukusora26.sbe.grpc.workflows.v1.ApplicationPage;
import com.mirukusora26.sbe.grpc.workflows.v1.ApplicationSubmit;
import com.mirukusora26.sbe.grpc.workflows.v1.ApplicationWorkflow;
import com.mirukusora26.sbe.grpc.workflows.v1.CalendarEvent;
import com.mirukusora26.sbe.grpc.workflows.v1.CalendarInput;
import com.mirukusora26.sbe.grpc.workflows.v1.CalendarPage;
import com.mirukusora26.sbe.grpc.workflows.v1.CalendarQuery;
import com.mirukusora26.sbe.grpc.workflows.v1.CalendarSave;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowHistoryQuery;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowInput;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowPage;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowPageQuery;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowSave;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowTarget;
import com.mirukusora26.sbe.grpc.workflows.v1.WorkflowsGrpc;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.swagger.v3.oas.annotations.media.Schema;
import jakarta.servlet.http.HttpServletRequest;
import java.util.List;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.MissingServletRequestParameterException;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.PutMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;

import static org.springframework.http.HttpMethod.GET;
import static org.springframework.http.HttpMethod.POST;
import static org.springframework.http.HttpMethod.PUT;

/** 일정과 신청의 공개 HTTP 계약을 Rust의 권한 검사와 영속 데이터에 연결한다. */
@RestController
public class WorkflowController {
    private static final String CALENDAR = "/me/calendar";
    private static final String MANAGE_CALENDAR = "/admin/calendar/events";
    private static final String SERVICE_CALENDAR = "/service-account/calendar/events";
    private static final String FORMS = "/application-workflows";
    private static final String MANAGE_FORMS = "/admin/application-workflows";
    private static final String MY_APPS = "/me/applications";
    private static final String REVIEW_APPS = "/admin/applications";
    private static final String ID = "/{id}";
    private static final String REVISIONS = ID + "/revisions";
    private static final String HISTORY = ID + "/history";
    private static final String APPLICATIONS = ID + "/applications";

    private final GatewayRpc gateway;
    private final WorkflowsGrpc.WorkflowsBlockingStub stub;

    WorkflowController(ManagedChannel channel, GatewayRpc gateway) {
        this.gateway = gateway;
        this.stub = WorkflowsGrpc.newBlockingStub(channel);
    }

    /** GET만 허용한다. 각 RPC에서 대상과 실제 사용자의 조회 범위를 다시 확인한다. */
    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
                paths.matcher(GET, CALENDAR), paths.matcher(GET, MANAGE_CALENDAR), paths.matcher(GET, SERVICE_CALENDAR),
                paths.matcher(GET, MANAGE_CALENDAR + REVISIONS),
                paths.matcher(GET, SERVICE_CALENDAR + REVISIONS), paths.matcher(GET, FORMS),
                paths.matcher(GET, MANAGE_FORMS), paths.matcher(GET, MANAGE_FORMS + "/assigned"),
                paths.matcher(GET, MANAGE_FORMS + REVISIONS), paths.matcher(GET, MANAGE_FORMS + APPLICATIONS),
                paths.matcher(GET, MY_APPS), paths.matcher(GET, MY_APPS + ID),
                paths.matcher(GET, MY_APPS + HISTORY), paths.matcher(GET, REVIEW_APPS + HISTORY)
        };
    }

    /** 쓰기 요청은 Bearer 토큰으로 인증되며 정확히 지정된 경로만 CSRF 예외가 된다. */
    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
                paths.matcher(POST, MANAGE_CALENDAR), paths.matcher(PUT, MANAGE_CALENDAR + ID),
                paths.matcher(POST, SERVICE_CALENDAR), paths.matcher(PUT, SERVICE_CALENDAR + ID),
                paths.matcher(POST, MANAGE_FORMS), paths.matcher(PUT, MANAGE_FORMS + ID),
                paths.matcher(POST, FORMS + APPLICATIONS), paths.matcher(PUT, MY_APPS + ID + "/cancel"),
                paths.matcher(PUT, REVIEW_APPS + ID + "/decision")
        };
    }

    private WorkflowsGrpc.WorkflowsBlockingStub rpc(HttpServletRequest request) {
        var headers = request.getHeaders(HttpHeaders.AUTHORIZATION);
        if (!headers.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        String bearer = headers.nextElement();
        if (headers.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        return gateway.forSession(stub, bearer);
    }

    record CalendarBody(Long expectedRevision, String title, String description, Long startAtUnixSeconds,
                        Long endAtUnixSeconds, String audience, Long classId, Long userId, Boolean cancelled,
                        @Schema(description = "서비스 일정 생성 요청의 재시도에 사용하는 원본 일정 ID",
                                minLength = 1, maxLength = 128, pattern = "^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$")
                        String originalEventId) {
        @Override public String toString() { return "CalendarBody[redacted]"; }
    }

    record CalendarView(long id, long revision, Long sourceServiceId, String title, String description,
                        long startAtUnixSeconds, long endAtUnixSeconds, String audience, Long classId,
                        Long userId, boolean cancelled, long changedAtUnixSeconds) {
        static CalendarView from(CalendarEvent source) {
            var entry = source.getEvent();
            return new CalendarView(source.getId(), source.getRevision(),
                    source.hasSourceServiceId() ? source.getSourceServiceId() : null,
                    entry.getTitle(), entry.getDescription(), entry.getStartAtUnixSeconds(),
                    entry.getEndAtUnixSeconds(), entry.getAudience(), entry.hasClassId() ? entry.getClassId() : null,
                    entry.hasUserId() ? entry.getUserId() : null, entry.getCancelled(), source.getChangedAtUnixSeconds());
        }

        @Override public String toString() { return "CalendarView[id=" + id + "]"; }
    }

    record FormBody(Long expectedRevision, String code, String title, String description, Long classId,
                    Long opensAtUnixSeconds, Long closesAtUnixSeconds, Boolean active, List<Long> reviewerIds) {
        @Override public String toString() { return "FormBody[redacted]"; }
    }

    record FormView(long id, long revision, String code, String title, String description, Long classId,
                    long opensAtUnixSeconds, long closesAtUnixSeconds, boolean active, List<Long> reviewerIds,
                    long changedAtUnixSeconds) {
        static FormView from(ApplicationWorkflow source) {
            var form = source.getWorkflow();
            return new FormView(source.getId(), source.getRevision(), form.getCode(), form.getTitle(),
                    form.getDescription(), form.hasClassId() ? form.getClassId() : null,
                    form.getOpensAtUnixSeconds(), form.getClosesAtUnixSeconds(), form.getActive(),
                    form.getReviewerIdsList(), source.getChangedAtUnixSeconds());
        }
    }

    record ApplicationBody(String statement) {
        @Override public String toString() { return "ApplicationBody[redacted]"; }
    }
    record DecisionBody(Long expectedRevision, String decision, String reason) {
        @Override public String toString() { return "DecisionBody[redacted]"; }
    }
    record CancelBody(Long expectedRevision) {}

    record ApplicationView(long id, long workflowId, long applicantId, long workflowRevision, String statement,
                           String status, long revision, long changedAtUnixSeconds) {
        static ApplicationView from(Application source) {
            return new ApplicationView(source.getId(), source.getWorkflowId(), source.getApplicantId(),
                    source.getWorkflowRevision(), source.getStatement(), source.getStatus(), source.getRevision(),
                    source.getChangedAtUnixSeconds());
        }

        @Override public String toString() { return "ApplicationView[id=" + id + ", revision=" + revision + "]"; }
    }

    record HistoryEntry(long revision, String status, String reason, long changedAtUnixSeconds) {
        static HistoryEntry from(ApplicationHistoryEntry source) {
            return new HistoryEntry(source.getRevision(), source.getStatus(), source.getReason(),
                    source.getChangedAtUnixSeconds());
        }

        @Override public String toString() { return "HistoryEntry[revision=" + revision + ", status=" + status + "]"; }
    }

    record Page<T>(List<T> items, Long nextBeforeId) {}
    record HistoryPage<T>(List<T> items, Long nextBeforeRevision) {}

    @GetMapping(CALENDAR)
    ResponseEntity<Page<CalendarView>> calendar(@RequestParam long fromUnixSeconds, @RequestParam long untilUnixSeconds,
                                               @RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(calendarPage(rpc(request).listCalendar(calendarQuery(fromUnixSeconds, untilUnixSeconds, beforeId))));
    }

    @GetMapping(MANAGE_CALENDAR)
    ResponseEntity<Page<CalendarView>> managedCalendar(@RequestParam long fromUnixSeconds, @RequestParam long untilUnixSeconds,
            @RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(calendarPage(rpc(request).listManagedCalendar(calendarQuery(fromUnixSeconds, untilUnixSeconds, beforeId))));
    }

    @GetMapping(SERVICE_CALENDAR)
    ResponseEntity<Page<CalendarView>> serviceCalendar(@RequestParam long fromUnixSeconds, @RequestParam long untilUnixSeconds,
            @RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(calendarPage(rpc(request).listServiceCalendar(calendarQuery(fromUnixSeconds, untilUnixSeconds, beforeId))));
    }

    @PostMapping(MANAGE_CALENDAR)
    ResponseEntity<CalendarView> createCalendar(@RequestBody CalendarBody body, HttpServletRequest request) {
        return created(CalendarView.from(rpc(request).saveCalendar(calendarInput(null, body))));
    }

    @PutMapping(MANAGE_CALENDAR + ID)
    ResponseEntity<CalendarView> changeCalendar(@PathVariable long id, @RequestBody CalendarBody body,
                                                HttpServletRequest request) {
        return ok(CalendarView.from(rpc(request).saveCalendar(calendarInput(id, body))));
    }

    @PostMapping(SERVICE_CALENDAR)
    ResponseEntity<CalendarView> createServiceCalendar(@RequestBody CalendarBody body, HttpServletRequest request) {
        return created(CalendarView.from(rpc(request).saveServiceCalendar(calendarInput(null, body))));
    }

    @PutMapping(SERVICE_CALENDAR + ID)
    ResponseEntity<CalendarView> changeServiceCalendar(@PathVariable long id, @RequestBody CalendarBody body,
                                                       HttpServletRequest request) {
        return ok(CalendarView.from(rpc(request).saveServiceCalendar(calendarInput(id, body))));
    }

    @GetMapping(MANAGE_CALENDAR + REVISIONS)
    ResponseEntity<HistoryPage<CalendarView>> calendarHistory(@PathVariable long id,
            @RequestParam(required = false) Long beforeRevision, HttpServletRequest request) {
        return ok(calendarHistory(rpc(request).listCalendarHistory(history(id, beforeRevision))));
    }

    @GetMapping(SERVICE_CALENDAR + REVISIONS)
    ResponseEntity<HistoryPage<CalendarView>> serviceCalendarHistory(@PathVariable long id,
            @RequestParam(required = false) Long beforeRevision, HttpServletRequest request) {
        return ok(calendarHistory(rpc(request).listServiceCalendarHistory(history(id, beforeRevision))));
    }

    @GetMapping(FORMS)
    ResponseEntity<Page<FormView>> forms(@RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(forms(rpc(request).listWorkflows(page(beforeId))));
    }

    @GetMapping(MANAGE_FORMS)
    ResponseEntity<Page<FormView>> managedForms(@RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(forms(rpc(request).listManagedWorkflows(page(beforeId))));
    }

    @GetMapping(MANAGE_FORMS + "/assigned")
    ResponseEntity<Page<FormView>> assignedForms(@RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(forms(rpc(request).listAssignedWorkflows(page(beforeId))));
    }

    @PostMapping(MANAGE_FORMS)
    ResponseEntity<FormView> createForm(@RequestBody FormBody body, HttpServletRequest request) {
        return created(FormView.from(rpc(request).saveWorkflow(formInput(null, body))));
    }

    @PutMapping(MANAGE_FORMS + ID)
    ResponseEntity<FormView> changeForm(@PathVariable long id, @RequestBody FormBody body, HttpServletRequest request) {
        return ok(FormView.from(rpc(request).saveWorkflow(formInput(id, body))));
    }

    @GetMapping(MANAGE_FORMS + REVISIONS)
    ResponseEntity<HistoryPage<FormView>> formHistory(@PathVariable long id,
            @RequestParam(required = false) Long beforeRevision, HttpServletRequest request) {
        var result = rpc(request).listWorkflowHistory(history(id, beforeRevision));
        return ok(new HistoryPage<>(result.getItemsList().stream().map(FormView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null));
    }

    @PostMapping(FORMS + APPLICATIONS)
    ResponseEntity<ApplicationView> submit(@PathVariable long id, @RequestBody ApplicationBody body,
                                           HttpServletRequest request) {
        if (body.statement() == null) throw invalid();
        return created(ApplicationView.from(rpc(request).submitApplication(
                ApplicationSubmit.newBuilder().setWorkflowId(id).setStatement(body.statement()).build())));
    }

    @GetMapping(MY_APPS)
    ResponseEntity<Page<ApplicationView>> ownApplications(@RequestParam(required = false) Long beforeId,
                                                          HttpServletRequest request) {
        return ok(applications(rpc(request).listOwnApplications(page(beforeId))));
    }

    @GetMapping(MY_APPS + ID)
    ResponseEntity<ApplicationView> ownApplication(@PathVariable long id, HttpServletRequest request) {
        return ok(ApplicationView.from(rpc(request).getOwnApplication(WorkflowTarget.newBuilder().setId(id).build())));
    }

    @GetMapping(MY_APPS + HISTORY)
    ResponseEntity<HistoryPage<HistoryEntry>> ownHistory(@PathVariable long id,
            @RequestParam(required = false) Long beforeRevision, HttpServletRequest request) {
        return ok(applicationHistory(rpc(request).listOwnApplicationHistory(history(id, beforeRevision))));
    }

    @PutMapping(MY_APPS + ID + "/cancel")
    ResponseEntity<ApplicationView> cancel(@PathVariable long id, @RequestBody CancelBody body,
                                           HttpServletRequest request) {
        if (body.expectedRevision() == null) throw invalid();
        return ok(ApplicationView.from(rpc(request).cancelApplication(
                ApplicationDecision.newBuilder().setId(id).setExpectedRevision(body.expectedRevision()).build())));
    }

    @GetMapping(MANAGE_FORMS + APPLICATIONS)
    ResponseEntity<Page<ApplicationView>> reviewApplications(@PathVariable long id,
            @RequestParam(required = false) Long beforeId, HttpServletRequest request) {
        return ok(applications(rpc(request).listReviewApplications(history(id, beforeId))));
    }

    @PutMapping(REVIEW_APPS + ID + "/decision")
    ResponseEntity<ApplicationView> decide(@PathVariable long id, @RequestBody DecisionBody body,
                                           HttpServletRequest request) {
        if (body.expectedRevision() == null || body.decision() == null) throw invalid();
        return ok(ApplicationView.from(rpc(request).decideApplication(ApplicationDecision.newBuilder().setId(id)
                .setExpectedRevision(body.expectedRevision()).setDecision(body.decision()).setReason(orEmpty(body.reason()))
                .build())));
    }

    @GetMapping(REVIEW_APPS + HISTORY)
    ResponseEntity<HistoryPage<HistoryEntry>> reviewHistory(@PathVariable long id,
            @RequestParam(required = false) Long beforeRevision, HttpServletRequest request) {
        return ok(applicationHistory(rpc(request).listReviewApplicationHistory(history(id, beforeRevision))));
    }

    private static CalendarSave calendarInput(Long id, CalendarBody body) {
        if (body.title() == null || body.startAtUnixSeconds() == null || body.endAtUnixSeconds() == null
                || body.audience() == null) throw invalid();
        var input = CalendarInput.newBuilder().setTitle(body.title()).setDescription(orEmpty(body.description()))
                .setStartAtUnixSeconds(body.startAtUnixSeconds()).setEndAtUnixSeconds(body.endAtUnixSeconds())
                .setAudience(body.audience()).setCancelled(Boolean.TRUE.equals(body.cancelled()));
        if (body.classId() != null) input.setClassId(body.classId());
        if (body.userId() != null) input.setUserId(body.userId());
        var command = CalendarSave.newBuilder().setEvent(input);
        if (id != null) command.setId(id);
        if (body.expectedRevision() != null) command.setExpectedRevision(body.expectedRevision());
        if (body.originalEventId() != null) command.setOriginalEventId(body.originalEventId());
        return command.build();
    }

    private static WorkflowSave formInput(Long id, FormBody body) {
        if (body.code() == null || body.title() == null || body.opensAtUnixSeconds() == null
                || body.closesAtUnixSeconds() == null || body.reviewerIds() == null
                || body.reviewerIds().size() > 20 || body.reviewerIds().stream().anyMatch(java.util.Objects::isNull)) {
            throw invalid();
        }
        var input = WorkflowInput.newBuilder().setCode(body.code()).setTitle(body.title())
                .setDescription(orEmpty(body.description())).setOpensAtUnixSeconds(body.opensAtUnixSeconds())
                .setClosesAtUnixSeconds(body.closesAtUnixSeconds()).setActive(!Boolean.FALSE.equals(body.active()))
                .addAllReviewerIds(body.reviewerIds());
        if (body.classId() != null) input.setClassId(body.classId());
        var command = WorkflowSave.newBuilder().setWorkflow(input);
        if (id != null) command.setId(id);
        if (body.expectedRevision() != null) command.setExpectedRevision(body.expectedRevision());
        return command.build();
    }

    private static WorkflowPageQuery page(Long beforeId) {
        var q = WorkflowPageQuery.newBuilder();
        if (beforeId != null) q.setBeforeId(beforeId);
        return q.build();
    }

    private static WorkflowHistoryQuery history(long id, Long cursor) {
        var q = WorkflowHistoryQuery.newBuilder().setId(id);
        if (cursor != null) q.setBefore(cursor);
        return q.build();
    }

    private static CalendarQuery calendarQuery(long from, long until, Long beforeId) {
        var q = CalendarQuery.newBuilder().setFromUnixSeconds(from).setUntilUnixSeconds(until);
        if (beforeId != null) q.setBeforeId(beforeId);
        return q.build();
    }

    private static Page<CalendarView> calendarPage(CalendarPage result) {
        return new Page<>(result.getItemsList().stream().map(CalendarView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null);
    }

    private static HistoryPage<CalendarView> calendarHistory(CalendarPage result) {
        return new HistoryPage<>(result.getItemsList().stream().map(CalendarView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null);
    }

    private static Page<FormView> forms(WorkflowPage result) {
        return new Page<>(result.getItemsList().stream().map(FormView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null);
    }

    private static Page<ApplicationView> applications(ApplicationPage result) {
        return new Page<>(result.getItemsList().stream().map(ApplicationView::from).toList(),
                result.hasNextBeforeId() ? result.getNextBeforeId() : null);
    }

    private static HistoryPage<HistoryEntry> applicationHistory(ApplicationHistoryPage result) {
        return new HistoryPage<>(result.getItemsList().stream().map(HistoryEntry::from).toList(),
                result.hasNextBeforeRevision() ? result.getNextBeforeRevision() : null);
    }

    private static String orEmpty(String value) { return value == null ? "" : value; }
    private static StatusRuntimeException invalid() { return Status.INVALID_ARGUMENT.asRuntimeException(); }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> rpcError(StatusRuntimeException error) {
        return noStore(switch (error.getStatus().getCode()) {
            case FAILED_PRECONDITION -> ApiError.response(HttpStatus.CONFLICT, "WORKFLOW_CLOSED");
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "CALENDAR_ORIGINAL_EVENT_CONFLICT");
            default -> ApiError.fromGrpc(error, "WORKFLOW_RESOURCE_NOT_FOUND", "WORKFLOW_CONFLICT");
        });
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class,
            MissingServletRequestParameterException.class})
    ResponseEntity<ApiError> inputError() {
        return noStore(ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT"));
    }

    private static ResponseEntity<ApiError> noStore(ResponseEntity<ApiError> response) {
        var headers = HttpHeaders.copyOf(response.getHeaders());
        headers.setCacheControl(CacheControl.noStore());
        return new ResponseEntity<>(response.getBody(), headers, response.getStatusCode());
    }

    private static <T> ResponseEntity<T> created(T body) {
        return ResponseEntity.status(HttpStatus.CREATED).cacheControl(CacheControl.noStore()).body(body);
    }

    private static <T> ResponseEntity<T> ok(T body) {
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }
}
