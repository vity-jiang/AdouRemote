using System;
using System.Collections.Generic;
using System.Net;
using System.Net.Sockets;
using System.Threading.Tasks;

namespace DeskLab {
    // One shared UDP listener, bounded by the authenticated switchboard sessions.
    internal sealed class Meeting : IDisposable {
        internal sealed class Slot {
            public Ticket Key=Ticket.Create();
            public readonly byte[] Challenge=KeyMaterial.Random(32);
            public Slot Other;
            public IPEndPoint Candidate,Verified;
            public int Budget=48;
            public readonly long Deadline=System.Diagnostics.Stopwatch.GetTimestamp()+90L*System.Diagnostics.Stopwatch.Frequency;
        }
        internal sealed class Pair:IDisposable{
            readonly Meeting owner;
            public readonly Slot First=new Slot(),Second=new Slot();
            public Pair(Meeting meeting){
                owner=meeting;First.Other=Second;Second.Other=First;
                lock(owner.pending){
                    owner.pending.Add(First.Key.Id,First);owner.pending.Add(Second.Key.Id,Second);
                }
            }
            public void Dispose(){
                lock(owner.pending){
                    owner.pending.Remove(First.Key.Id);owner.pending.Remove(Second.Key.Id);
                    First.Key.Dispose();Second.Key.Dispose();
                }
            }
        }
        readonly UdpClient udp;
        readonly Dictionary<Guid,Slot> pending=new Dictionary<Guid,Slot>();
        internal IPEndPoint Local=>(IPEndPoint)udp.Client.LocalEndPoint;
        volatile bool closed;
        public Meeting(IPAddress ip,int port){
            udp=new UdpClient(new IPEndPoint(ip,port));
            Task.Run(Listen);
        }
        async Task Listen(){
            while(!closed){
                try{
                    var p=await udp.ReceiveAsync().ConfigureAwait(false);
                    if(p.Buffer.Length!=Ticket.WireSize||p.RemoteEndPoint.Port<1024)continue;
                    var bytes=new byte[16];Buffer.BlockCopy(p.Buffer,0,bytes,0,16);
                    lock(pending){
                        if(!pending.TryGetValue(new Guid(bytes),out var s)||
                            System.Diagnostics.Stopwatch.GetTimestamp()>=s.Deadline||s.Budget<=0||!s.Key.Valid(p.Buffer))continue;
                        --s.Budget;
                        var endpoint=p.RemoteEndPoint;
                        if(p.Buffer[16]==1&&s.Verified==null){
                            if(s.Candidate==null)s.Candidate=endpoint;
                            if(endpoint.Equals(s.Candidate))Send(s.Key.Packet(2,s.Challenge),endpoint);
                        }else if(p.Buffer[16]==3&&endpoint.Equals(s.Candidate)){
                            int diff=0;
                            for(int i=0;i<32;i++)diff|=p.Buffer[17+i]^s.Challenge[i];
                            if(diff!=0)continue;
                            s.Verified=endpoint;
                            var other=s.Other;
                            if(other.Verified==null||endpoint.Equals(other.Verified))continue;
                            Send(s.Key.Describe(other.Verified),endpoint);
                            Send(other.Key.Describe(endpoint),other.Verified);
                        }
                    }
                }catch(ObjectDisposedException){return;}
                catch(SocketException){if(closed)return;await Task.Delay(10);}
            }
        }
        void Send(byte[] response,IPEndPoint recipient){udp.Send(response,response.Length,recipient);}
        public void Dispose(){closed=true;udp.Close();}
    }
}
