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

@WebMvcTest(AcademicController.class)
@Import(WebSecurityConfig.class)
class AcademicControllerTest {
    private static final String STUDENT = "/academic/students/23/years/2024";
    private static final String SESSION = "Bearer academic-session";

    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private final AcademicsGrpc.AcademicsBlockingStub academic = mock(AcademicsGrpc.AcademicsBlockingStub.class);

    @BeforeEach
    void session() {
        doReturn(academic).when(gateway).forSession(any(AcademicsGrpc.AcademicsBlockingStub.class), eq(SESSION));
    }

    @Test
    void initialPlacementPassesZeroAndEffectiveDate() throws Exception {
        var request = SetPlacementRequest.newBuilder().setStudentId(23).setYear(2024).setClassId(4)
                .setEffectiveDate("2024-03-01").setExpectedRevision(0).build();
        when(academic.setPlacement(request)).thenReturn(PlacementResult.newBuilder().setEnrollmentId(7).setRevision(1).build());
        mvc.perform(put(STUDENT + "/placement").header("Authorization", SESSION).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"classId\":4,\"expectedRevision\":0,\"effectiveDate\":\"2024-03-01\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.enrollmentId").value(7)).andExpect(jsonPath("$.revision").value(1));
    }

    @Test
    void missingRevisionStopsWriteBeforeRpc() throws Exception {
        mvc.perform(put(STUDENT + "/placement").header("Authorization", SESSION).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"classId\":4,\"effectiveDate\":\"2024-03-01\"}"))
                .andExpect(status().isBadRequest()).andExpect(jsonPath("$.code").value("INVALID_ARGUMENT"));
        verifyNoInteractions(academic);
    }

    @Test
    void staleStatusChangeConflictsAndDoesNotBecomeAnUpstreamError() throws Exception {
        when(academic.setEnrollmentStatus(any())).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(put(STUDENT + "/status").header("Authorization", SESSION).contentType(MediaType.APPLICATION_JSON)
                        .content("{\"status\":\"GRADUATED\",\"expectedRevision\":2,\"effectiveDate\":\"2024-12-01\"}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("REVISION_CONFLICT"));
    }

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
