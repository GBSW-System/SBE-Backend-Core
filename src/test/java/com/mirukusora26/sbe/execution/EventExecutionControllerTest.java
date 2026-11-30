package com.mirukusora26.sbe.execution;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.execution.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.hamcrest.Matchers.containsString;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** 실행할 작업이 없는 경우와 작업 수령·예약·구독을 요청하는 경우의 REST 계약을 검증한다. */
@WebMvcTest(EventExecutionController.class)
@Import(WebSecurityConfig.class)
class EventExecutionControllerTest {
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String AUTH = "Bearer fixture";
    /** 서비스 계정이 자신의 작업을 수령·처리하는 경로다. */
    private static final String JOBS = "/service-account/jobs";
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 이벤트·작업 실행 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    private EventExecutionGrpc.EventExecutionBlockingStub rpc;

    /** 서비스 계정으로 요청한 이벤트·작업 RPC가 테스트용 스텁을 사용하도록 설정한다. */
    @BeforeEach
    void useTestRpc() {
        rpc = mock(EventExecutionGrpc.EventExecutionBlockingStub.class);
        when(gateway.forSession(any(EventExecutionGrpc.EventExecutionBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

    /**
     * 대기열이 비면 204를 보내고 작업이 있으면 페이로드와 임대 토큰을 캐싱 금지 응답으로 보내는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void claimReturns204ForEmptyQueueAndUncachedTypedPayloadForWork() throws Exception {
        var job = JobDelivery.newBuilder().setJobId(17).setAttempt(2).setEventId("event-1")
                .setEventType("academic.student.class_changed").setEventVersion(1)
                .setPayloadJson("{\"student_id\":4}").setLeaseToken("receipt").setLeaseUntilUnixSeconds(910).build();
        when(rpc.claimJob(Empty.getDefaultInstance())).thenReturn(ClaimJobResponse.getDefaultInstance(),
                ClaimJobResponse.newBuilder().setJob(job).build());

        mvc.perform(post(JOBS + "/claim").header(HttpHeaders.AUTHORIZATION, AUTH)).andExpect(status().isNoContent());
        mvc.perform(post(JOBS + "/claim").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(header().string("Cache-Control", containsString("no-store")))
                .andExpect(jsonPath("$.eventId").value("event-1")).andExpect(jsonPath("$.payload.student_id").value(4))
                .andExpect(jsonPath("$.attempt").value(2)).andExpect(jsonPath("$.leaseToken").value("receipt"));
    }

    /**
     * 소수 시각은 거절하고 정상 예약에는 중복 실행을 구별할 멱등 키를 전달하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void scheduleRejectsFractionalTimeAndSendsIdempotencyKey() throws Exception {
        mvc.perform(post(JOBS).header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                .content("{\"taskKey\":\"sync\",\"runAtUnixSeconds\":8.5,\"idempotencyKey\":\"one\"}"))
                .andExpect(status().isBadRequest());
        verifyNoInteractions(rpc);
        var schedule = ScheduleTaskRequest.newBuilder().setTaskKey("sync").setRunAtUnixSeconds(8)
                .setIdempotencyKey("one").build();
        when(rpc.scheduleTask(schedule)).thenReturn(JobId.newBuilder().setJobId(11).build());
        mvc.perform(post(JOBS).header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                .content("{\"taskKey\":\"sync\",\"runAtUnixSeconds\":8,\"idempotencyKey\":\"one\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.jobId").value(11));
    }

    /**
     * 기한이 지난 임대에 대한 처리 충돌과 명시한 서비스의 이벤트 구독 변경을 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void mapsStaleLeaseAndExplicitServiceSubscription() throws Exception {
        var receipt = JobReceipt.newBuilder().setJobId(11).setLeaseToken("old").build();
        when(rpc.ackJob(receipt)).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(post(JOBS + "/11/ack").header(HttpHeaders.AUTHORIZATION, AUTH)
                .contentType(MediaType.APPLICATION_JSON).content("{\"leaseToken\":\"old\"}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("JOB_CONFLICT"));

        String event = "academic.student.class_changed";
        mvc.perform(put("/admin/services/3/subscriptions/" + event).header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isNoContent());
        verify(rpc).setSubscription(SetSubscriptionRequest.newBuilder().setServiceId(3).setEventType(event).setEnabled(true).build());
    }
}
