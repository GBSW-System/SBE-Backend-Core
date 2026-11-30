package com.mirukusora26.sbe.academic;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.academics.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** 학적 배정·상태 변경의 리비전과 적용일이 gRPC 요청 및 HTTP 응답에 어떻게 반영되는지 검증한다. */
@WebMvcTest(AcademicController.class)
@Import(WebSecurityConfig.class)
class AcademicControllerTest {
    /** 배정·상태·이력 테스트에서 공통으로 사용하는 학생과 학년도의 경로다. */
    private static final String STUDENT = "/academic/students/23/years/2024";
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String SESSION = "Bearer academic-session";

    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 학적 배정 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    private final AcademicsGrpc.AcademicsBlockingStub academic = mock(AcademicsGrpc.AcademicsBlockingStub.class);

    /** 테스트 세션을 붙인 학적 RPC가 모의 학적 서비스로 전달되도록 설정한다. */
    @BeforeEach
    void session() {
        doReturn(academic).when(gateway).forSession(any(AcademicsGrpc.AcademicsBlockingStub.class), eq(SESSION));
    }

    /**
     * 첫 학적 배정이 기대 리비전 0과 요청한 적용일을 그대로 코어로 보내는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void initialPlacementPassesZeroAndEffectiveDate() throws Exception {
        var request = SetPlacementRequest.newBuilder().setStudentId(23).setYear(2024).setClassId(4)
                .setEffectiveDate("2024-03-01").setExpectedRevision(0).build();
        when(academic.setPlacement(request)).thenReturn(PlacementResult.newBuilder().setEnrollmentId(7).setRevision(1).build());
        mvc.perform(put(STUDENT + "/placement").header("Authorization", SESSION).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"classId\":4,\"expectedRevision\":0,\"effectiveDate\":\"2024-03-01\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.enrollmentId").value(7)).andExpect(jsonPath("$.revision").value(1));
    }

    /**
     * 기대 리비전을 생략한 학적 변경은 코어를 호출하기 전에 거절해야 한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void missingRevisionStopsWriteBeforeRpc() throws Exception {
        mvc.perform(put(STUDENT + "/placement").header("Authorization", SESSION).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"classId\":4,\"effectiveDate\":\"2024-03-01\"}"))
                .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_ARGUMENT"));
        verifyNoInteractions(academic);
    }

    /**
     * 이미 변경된 학적을 갱신하려는 요청에 HTTP 409를 돌려주는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void staleStatusChangeConflictsAndDoesNotBecomeAnUpstreamError() throws Exception {
        when(academic.setEnrollmentStatus(any())).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(put(STUDENT + "/status").header("Authorization", SESSION).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"status\":\"GRADUATED\",\"expectedRevision\":2,\"effectiveDate\":\"2024-12-01\"}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("REVISION_CONFLICT"));
    }

    /**
     * 과거 학적 이력에 적용일이 없으면 응답에서 날짜를 생략하고 이력의 캐싱을 막는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void historyOmitsUnknownLegacyDateAndPreventsSharedCaching() throws Exception {
        when(academic.listPlacements(ListPlacementsRequest.newBuilder().setStudentId(23).setYear(2024).setBeforeRevision(2).build()))
                .thenReturn(PlacementPage.newBuilder().addPlacements(PlacementRecord.newBuilder()
                        .setClassId(1).setRevision(1).setRecordedAt("2026-11-30T00:00:00Z").setStatus("ENROLLED")).build());
        mvc.perform(get(STUDENT + "/placements").header("Authorization", SESSION).param("beforeRevision", "2"))
                .andExpect(status().isOk()).andExpect(header().string("Cache-Control", "no-store"))
                .andExpect(jsonPath("$.placements[0].classId").value(1))
                .andExpect(jsonPath("$.placements[0].effectiveDate").doesNotExist());
    }
}
