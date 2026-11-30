package com.mirukusora26.sbe.academic;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.mirukusora26.sbe.grpc.school.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** 본인 배정, 현재 학기, 학급 명단과 일괄 배정 API의 호출 범위와 오류 응답을 검증한다. */
@WebMvcTest(AcademicDirectoryController.class)
@Import(WebSecurityConfig.class)
class AcademicDirectoryControllerTest {
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    static final String SESSION = "Bearer academic-test";
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 학사 디렉터리 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    final AcademicDirectoryGrpc.AcademicDirectoryBlockingStub school = mock(AcademicDirectoryGrpc.AcademicDirectoryBlockingStub.class);

    /** 학사 디렉터리 요청의 인증 헤더가 맞을 때 해당 RPC 스텁을 돌려주도록 설정한다. */
    @BeforeEach void setup() {
        doReturn(school).when(gateway).forSession(any(AcademicDirectoryGrpc.AcademicDirectoryBlockingStub.class), eq(SESSION));
    }
    /**
     * 본인 배정 조회의 사용자 식별은 세션에 맡기고 요청에서 받은 날짜만 코어에 전달하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test void readSelfPlacementWithoutAcceptingAnImpersonatedSubject() throws Exception {
        // 아래 HTTP 요청에는 다른 학생 ID를 넣는다. 실제 RPC에는 날짜만 전달되어야 대역이 일치한다.
        when(school.getPlacement(DirectoryPlacementRequest.newBuilder().setDate("2024-04-01").build()))
                .thenReturn(SchoolDocument.newBuilder().setJson("{\"classId\":5}").build());
        mvc.perform(get("/me/placement").header("Authorization", SESSION).param("date", "2024-04-01").param("studentId", "999"))
                .andExpect(status().isOk()).andExpect(header().string("Cache-Control", "no-store")).andExpect(jsonPath("$.classId").value(5));
    }
    /**
     * 현재 학기 조회가 학기 목록 RPC에 현재 시점 조회 옵션을 지정하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test void currentSemesterUsesTheCurrentDayRpc() throws Exception {
        when(school.readCatalog(SchoolCatalogRead.newBuilder().setCatalog(SchoolCatalog.SEMESTERS).setCurrent(true).build()))
                .thenReturn(SchoolDocument.newBuilder().setJson("{\"id\":3}").build());
        mvc.perform(get("/academic/semesters/current").header("Authorization", SESSION))
                .andExpect(status().isOk()).andExpect(jsonPath("$.id").value(3));
    }
    /**
     * 해당 학급의 명단을 읽을 권한이 없을 때 HTTP 403을 돌려주는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test void scopedRosterDenialReturnsForbidden() throws Exception {
        when(school.getRoster(DirectoryRosterRequest.newBuilder().setClassId(2).setDate("2024-03-01").build()))
                .thenThrow(Status.PERMISSION_DENIED.asRuntimeException());
        mvc.perform(get("/academic/classes/2/roster").header("Authorization", SESSION).param("date", "2024-03-01"))
                .andExpect(status().isForbidden());
    }
    /**
     * 이미 오래된 학적 일괄 변경 미리보기를 적용하려 하면 충돌로 응답하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test void replayAfterStalePreviewReturnsConflict() throws Exception {
        when(school.applyBatch(SchoolBatchApply.newBuilder().setBatchId("test-batch").build())).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(post("/academic/batches/test-batch/apply").header("Authorization", SESSION))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("REVISION_CONFLICT"));
    }
}
