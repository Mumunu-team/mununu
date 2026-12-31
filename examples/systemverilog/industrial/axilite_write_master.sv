// AXI-Lite write master that may start a write before the last one is answered
//
// The master offers an address and its data on their own channels, counts the
// writes that still wait for a response in `owed`, and starts a new write while
// at most one is unanswered. AXI-Lite allows that; a slave that can only take
// one write at a time has to hold `awready` low. `stall` delays the response
// handshake, so a response can wait while the next write starts.
//
// Address and data values are left out: the example is about the handshakes.

module axilite_write_master (
    input  logic clk,
    input  logic rst,
    input  logic start,
    input  logic stall,
    // write address channel
    output logic awvalid,
    input  logic awready,
    // write data channel
    output logic wvalid,
    input  logic wready,
    // write response channel
    input  logic bvalid,
    output logic bready
);

    logic [1:0] owed;   // writes started and not answered yet: 0, 1 or 2

    wire begin_write = start && !awvalid && !wvalid && (owed < 2'd2);
    wire b_taken     = bvalid && bready;

    assign bready = !stall;

    always_ff @(posedge clk or posedge rst) begin
        if (rst) begin
            awvalid <= 1'b0;
            wvalid  <= 1'b0;
            owed    <= 2'd0;
        end else begin
            if (awvalid && awready) awvalid <= 1'b0;
            if (wvalid && wready)   wvalid  <= 1'b0;
            if (begin_write) begin
                awvalid <= 1'b1;
                wvalid  <= 1'b1;
            end
            owed <= owed + 2'(begin_write) - 2'(b_taken);
        end
    end

endmodule
