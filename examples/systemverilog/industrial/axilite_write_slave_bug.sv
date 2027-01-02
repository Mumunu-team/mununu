// AXI-Lite write slave that releases its write slot too early (buggy)
//
// The slave takes one write at a time: `slot_busy` is set when an address is
// accepted and stops the next address. It has to stay set until the master has
// taken the response. Here it is cleared when the DATA is accepted.
//
// What goes wrong when the master holds `bready` low:
//   1. write 1: address and data accepted, `bvalid` rises, the slot is free;
//   2. write 2: address and data accepted while response 1 is still waiting;
//   3. `bvalid` is already high, so the second response has nowhere to go.
//      Two writes were accepted and one response is given.
//
// This class of defect is described by ZipCPU for a vendor template:
//   https://zipcpu.com/formal/2019/05/13/axifull.html
// The code below was written from the AXI-Lite handshake rules and that
// description. It is a constructed example, not a copy of any vendor's code
// and not a finding about a product.
//
// Address and data values are left out: the defect is in the handshakes.

module axilite_write_slave_bug (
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
                bvalid <= 1'b0;
            end
            if (w_taken) begin
                data_due  <= 1'b0;
                bvalid    <= 1'b1;
                slot_busy <= 1'b0;   // BUG: the response has not been taken yet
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
