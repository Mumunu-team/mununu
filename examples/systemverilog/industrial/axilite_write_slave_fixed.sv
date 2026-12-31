// AXI-Lite write slave that keeps its write slot until the response is taken
//
// The corrected pair of `axilite_write_slave_bug.sv`. The one difference in
// behaviour: `slot_busy` is cleared by the response handshake
// (`bvalid && bready`), not when the data is accepted. No address is accepted
// while a response waits, so no response is lost.
//
// Address and data values are left out: the defect is in the handshakes.

module axilite_write_slave_fixed (
    input  logic clk,
    input  logic rst,
    // write address channel
    input  logic awvalid,
    output logic awready,
    // write data channel
    input  logic wvalid,
    output logic wready,
    // write response channel
    output logic bvalid,
    input  logic bready
);

    logic slot_busy;   // a write is in progress: accept no other address
    logic data_due;    // its address is in, its data is not

    wire aw_taken = awvalid && awready;
    wire w_taken  = wvalid  && wready;
    wire b_taken  = bvalid  && bready;

    assign awready = !slot_busy;
    assign wready  = data_due;

    always_ff @(posedge clk or posedge rst) begin
        if (rst) begin
            slot_busy <= 1'b0;
            data_due  <= 1'b0;
            bvalid    <= 1'b0;
        end else begin
            if (b_taken) begin
                bvalid    <= 1'b0;
                slot_busy <= 1'b0;
            end
            if (w_taken) begin
                data_due <= 1'b0;
                bvalid   <= 1'b1;
            end
            if (aw_taken) begin
                slot_busy <= 1'b1;
                data_due  <= 1'b1;
            end
        end
    end

    // No data is accepted while an earlier response still waits: the slave has
    // one place for a response, so that write would never be answered.
    a_no_response_lost: assert property (@(posedge clk) disable iff (rst)
        (bvalid && !bready) |-> !w_taken);

    // Handshake rule: a response, once offered, stays until it is taken.
    a_response_stays: assert property (@(posedge clk) disable iff (rst)
        (bvalid && !bready) |=> bvalid);

    // The situation the two assertions are about does occur.
    c_response_waits: cover property (@(posedge clk) disable iff (rst)
        bvalid && !bready);

endmodule
